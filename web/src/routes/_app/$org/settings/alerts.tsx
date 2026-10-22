import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { BellRing, Pencil, Plus, Send, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  channelQuery,
  channelsQuery,
  checksQuery,
  deliveriesQuery,
  escalationPoliciesQuery,
  keys,
  projectsQuery,
  routesQuery,
} from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { EscalationPolicies } from "#/components/app/escalation-policies";
import { clearServerErrors, placeError, retireServerError, useAppForm, withForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { Switch } from "#/components/ui/switch";

type ChannelConfig = Schemas["ChannelConfig"];
type ChannelPatch = Schemas["ChannelPatch"];
type Kind = ChannelConfig["kind"];

export const Route = createFileRoute("/_app/$org/settings/alerts")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(routesQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
      context.queryClient.ensureQueryData(escalationPoliciesQuery(params.org)),
    ]),
  staticData: { crumb: "Alerts" },
  head: () => ({ meta: [{ title: "Alerts · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Alerts,
});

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
];

const kindSpec = (kind: string) => KINDS.find((k) => k.value === kind) ?? KINDS[0]!;

/** Stands in for a stored credential the browser is never sent. */
const SET = "••••••••••••";

/** The API's `config.<field>` errors all belong to the one value input. */
const channelField = (field: string) =>
  field === "name"
    ? "name"
    : field.startsWith("config.")
      ? field === "config.secret"
        ? "secret"
        : "value"
      : undefined;

function recipients(value: string): string[] {
  return value
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function buildConfig(kind: Kind, value: string, secret: string): ChannelConfig {
  switch (kind) {
    case "email":
      return { kind, to: recipients(value) };
    case "pagerduty":
      return { kind, routingKey: value.trim() };
    case "webhook":
      return { kind, url: value.trim(), secret: secret.trim() || null };
    default:
      return { kind, webhookUrl: value.trim() };
  }
}

/** Blank credentials are left out, so the server keeps what it stored. */
function buildPatch(kind: Kind, value: string, secret: string, stopSigning: boolean): ChannelPatch {
  const given = value.trim() || undefined;
  switch (kind) {
    case "email":
      return { kind, to: recipients(value) };
    case "pagerduty":
      return { kind, routingKey: given };
    case "webhook":
      return { kind, url: given, ...(stopSigning ? { secret: null } : secret.trim() ? { secret: secret.trim() } : {}) };
    default:
      return { kind, webhookUrl: given };
  }
}

type ChannelValues = {
  kind: Kind;
  name: string;
  value: string;
  secret: string;
  stopSigning: boolean;
  routeAll: boolean;
};

const CHANNEL_DEFAULTS: ChannelValues = {
  kind: "slack",
  name: "",
  value: "",
  secret: "",
  stopSigning: false,
  routeAll: true,
};

function ChannelForm({
  org,
  detail,
  onDone,
}: {
  org: string;
  /** The channel being edited; absent when adding one. */
  detail?: Schemas["ChannelDetail"];
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const stored = detail?.settings;
  const form = useAppForm({
    defaultValues: {
      ...CHANNEL_DEFAULTS,
      kind: (detail?.kind as Kind | undefined) ?? CHANNEL_DEFAULTS.kind,
      name: detail?.name ?? "",
      value: stored?.kind === "email" ? stored.to.join(", ") : "",
    },
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      const spec = kindSpec(value.kind);
      try {
        if (detail) {
          await unwrap(
            api.PATCH("/api/v1/orgs/{org}/channels/{id}", {
              params: { path: { org, id: detail.id } },
              body: {
                name: value.name.trim() || spec.label,
                config: buildPatch(value.kind, value.value, value.secret, value.stopSigning),
              },
            }),
          );
        } else {
          await unwrap(
            api.POST("/api/v1/orgs/{org}/channels", {
              params: { path: { org } },
              body: {
                name: value.name.trim() || spec.label,
                config: buildConfig(value.kind, value.value, value.secret),
                routeAll: value.routeAll,
                enabled: true,
              },
            }),
          );
        }
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: [...keys.org(org), "channels"] }),
          queryClient.invalidateQueries({ queryKey: [...keys.org(org), "alert-routes"] }),
        ]);
        onDone();
      } catch (cause) {
        setError(placeError(form, cause, channelField));
      }
    },
  });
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
      <FieldGroup>
        {error && (
          <InlineAlert tone="bad" title={detail ? "Not saved" : "Not added"}>
            {error}
          </InlineAlert>
        )}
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
            return (
              <>
                <form.AppField name="name">
                  {(field) => <field.TextField label="Name" placeholder={`${spec.label} on-call`} />}
                </form.AppField>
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
                {kind === "webhook" && (
                  <SigningSecret signed={keeps && stored?.kind === "webhook" && stored.signed} form={form} />
                )}
              </>
            );
          }}
        </form.Subscribe>
        {!detail && (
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
      <DialogFooter className="mt-6">
        <Button type="button" variant="outline" onClick={onDone}>
          Cancel
        </Button>
        <form.AppForm>
          <form.SubmitButton>{detail ? "Save channel" : "Add channel"}</form.SubmitButton>
        </form.AppForm>
      </DialogFooter>
    </form>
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
                        Requests carry <code>X-Ferricheck-Signature: t=…,v1=…</code>, an HMAC-SHA256 of{" "}
                        <code>t.body</code>.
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

function ChannelDialog({
  org,
  channel,
  open,
  onOpenChange,
}: {
  org: string;
  channel?: Schemas["Channel"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const detail = useQuery({ ...channelQuery(org, channel?.id ?? ""), enabled: open && channel !== undefined });
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{channel ? `Edit ${channel.name}` : "Add an alert channel"}</DialogTitle>
          <DialogDescription>
            {channel
              ? "Stored credentials stay on the server; type one only to replace it."
              : "Where incidents are announced. Credentials are encrypted at rest."}
          </DialogDescription>
        </DialogHeader>
        {!channel ? (
          <ChannelForm org={org} onDone={() => onOpenChange(false)} />
        ) : detail.data ? (
          <ChannelForm key={detail.data.id} org={org} detail={detail.data} onDone={() => onOpenChange(false)} />
        ) : detail.error ? (
          <InlineAlert tone="bad" title="Could not load the channel">
            {detail.error.message}
          </InlineAlert>
        ) : (
          <div className="flex flex-col gap-5">
            <Skeleton className="h-14" />
            <Skeleton className="h-14" />
            <Skeleton className="h-14" />
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}

type RouteValues = { target: string; scope: string; tags: string; events: string[]; remind: string };

const REMINDERS = [
  { value: "off", label: "Never" },
  { value: "15", label: "Every 15 minutes" },
  { value: "30", label: "Every 30 minutes" },
  { value: "60", label: "Every hour" },
  { value: "120", label: "Every 2 hours" },
];

function tagList(value: string): string[] {
  return value
    .split(",")
    .map((tag) => tag.trim())
    .filter(Boolean);
}

/** Only the tags input shows its own error; the rest go to the form's alert. */
const routeField = (field: string) => (field === "tags" ? "tags" : undefined);

function RouteForm({
  org,
  channels,
  policies,
  route,
  onDone,
}: {
  org: string;
  channels: Schemas["Channel"][];
  policies: Schemas["EscalationPolicy"][];
  route?: Schemas["Route"];
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const [error, setError] = useState<string>();
  const firstTarget = channels[0] ? `channel:${channels[0].id}` : policies[0] ? `policy:${policies[0].id}` : "";
  const form = useAppForm({
    defaultValues: {
      target: route?.policyId
        ? `policy:${route.policyId}`
        : route?.channelId
          ? `channel:${route.channelId}`
          : firstTarget,
      scope: route?.checkId
        ? `check:${route.checkId}`
        : route?.projectId
          ? `project:${route.projectId}`
          : route?.tags.length
            ? "tags"
            : "all",
      tags: route?.tags.join(", ") ?? "",
      events: route?.events ?? ["opened", "resolved"],
      remind: route?.remindMinutes ? String(route.remindMinutes) : "off",
    } satisfies RouteValues as RouteValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      const body = {
        channelId: value.target.startsWith("channel:") ? value.target.slice(8) : null,
        policyId: value.target.startsWith("policy:") ? value.target.slice(7) : null,
        projectId: value.scope.startsWith("project:") ? value.scope.slice(8) : null,
        checkId: value.scope.startsWith("check:") ? value.scope.slice(6) : null,
        tags: value.scope === "tags" ? tagList(value.tags) : [],
        events: value.events,
        remindMinutes: value.remind === "off" ? null : Number(value.remind),
      };
      try {
        await unwrap(
          route
            ? api.PUT("/api/v1/orgs/{org}/alert-routes/{id}", { params: { path: { org, id: route.id } }, body })
            : api.POST("/api/v1/orgs/{org}/alert-routes", { params: { path: { org } }, body }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "alert-routes"] });
        onDone();
      } catch (cause) {
        setError(placeError(form, cause, routeField));
      }
    },
  });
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
      <FieldGroup>
        {error && (
          <InlineAlert tone="bad" title="Not saved">
            {error}
          </InlineAlert>
        )}
        <form.Field name="target">
          {(field) => (
            <Field>
              <FieldLabel>Send to</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Send to">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {channels.map((c) => (
                    <SelectItem key={c.id} value={`channel:${c.id}`}>
                      {c.name}
                    </SelectItem>
                  ))}
                  {policies.map((p) => (
                    <SelectItem key={p.id} value={`policy:${p.id}`}>
                      Escalation: {p.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          )}
        </form.Field>
        <form.Field name="scope">
          {(field) => (
            <Field>
              <FieldLabel>For</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="For">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">Every check</SelectItem>
                  <SelectItem value="tags">Checks with a tag</SelectItem>
                  {projects.map((p) => (
                    <SelectItem key={p.id} value={`project:${p.id}`}>
                      Project: {p.name}
                    </SelectItem>
                  ))}
                  {checks.map((c) => (
                    <SelectItem key={c.id} value={`check:${c.id}`}>
                      Check: {c.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          )}
        </form.Field>
        <form.Subscribe selector={(state) => state.values.scope}>
          {(scope) =>
            scope === "tags" && (
              <form.AppField
                name="tags"
                validators={{ onSubmit: ({ value }) => (tagList(value).length ? undefined : "Name at least one tag.") }}
              >
                {(field) => (
                  <field.TextField
                    label="Tags"
                    placeholder="payments, billing"
                    description="Checks carrying any of these. Comma separated."
                  />
                )}
              </form.AppField>
            )
          }
        </form.Subscribe>
        <form.Field
          name="events"
          validators={{ onSubmit: ({ value }) => (value.length === 0 ? "Pick at least one event." : undefined) }}
        >
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">When</FieldLegend>
              <div className="flex flex-wrap gap-4">
                {["opened", "acknowledged", "resolved"].map((event) => (
                  <label key={event} className="flex items-center gap-2">
                    <Checkbox
                      checked={field.state.value.includes(event)}
                      onCheckedChange={(checked) =>
                        field.handleChange(
                          checked ? [...field.state.value, event] : field.state.value.filter((e) => e !== event),
                        )
                      }
                    />
                    {statusLabel(event)}
                  </label>
                ))}
              </div>
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
        <form.Field name="remind">
          {(field) => (
            <Field>
              <FieldLabel>Remind</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Remind">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {REMINDERS.map((r) => (
                    <SelectItem key={r.value} value={r.value}>
                      {r.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>
                Repeats the alert while the incident is open and nobody has acknowledged it.
              </FieldDescription>
            </Field>
          )}
        </form.Field>
      </FieldGroup>
      <DialogFooter className="mt-6">
        <Button type="button" variant="outline" onClick={onDone}>
          Cancel
        </Button>
        <form.AppForm>
          <form.SubmitButton>{route ? "Save route" : "Add route"}</form.SubmitButton>
        </form.AppForm>
      </DialogFooter>
    </form>
  );
}

function RouteDialog({
  org,
  channels,
  policies,
  route,
  open,
  onOpenChange,
}: {
  org: string;
  channels: Schemas["Channel"][];
  policies: Schemas["EscalationPolicy"][];
  route?: Schemas["Route"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{route ? "Edit route" : "Route incidents"}</DialogTitle>
          <DialogDescription>
            Which checks' incidents go to a channel or an escalation policy, and when.
          </DialogDescription>
        </DialogHeader>
        <RouteForm
          key={route?.id ?? "new"}
          org={org}
          channels={channels}
          policies={policies}
          route={route}
          onDone={() => onOpenChange(false)}
        />
      </DialogContent>
    </Dialog>
  );
}

/**
 * What a dialog is for: a new record, or the one being edited. The record
 * outlives `open`, so the dialog keeps its content while it animates closed.
 */
type Editing<T> = { open: boolean; item?: T };

function Alerts() {
  const { org } = Route.useParams();
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const { data: routes } = useSuspenseQuery(routesQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const { data: policies } = useSuspenseQuery(escalationPoliciesQuery(org));
  const deliveries = useQuery(deliveriesQuery(org));
  const [channelDialog, setChannelDialog] = useState<Editing<Schemas["Channel"]>>({ open: false });
  const [routeDialog, setRouteDialog] = useState<Editing<Schemas["Route"]>>({ open: false });
  const invalidates = [
    [...keys.org(org), "channels"],
    [...keys.org(org), "alert-routes"],
  ];
  const test = useAction(
    (id: string) => unwrap(api.POST("/api/v1/orgs/{org}/channels/{id}/test", { params: { path: { org, id } } })),
    { success: "Test alert delivered" },
  );
  const toggle = useAction(
    (channel: Schemas["Channel"]) =>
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
    {
      success: "Channel deleted",
      invalidates,
    },
  );
  const removeRoute = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/alert-routes/{id}", { params: { path: { org, id } } })),
    { invalidates },
  );
  const channelName = new Map(channels.map((c) => [c.id, c.name]));
  const policyName = new Map(policies.map((p) => [p.id, p.name]));
  const targetOf = (route: Schemas["Route"]) =>
    route.policyId
      ? `Escalation: ${policyName.get(route.policyId) ?? "deleted policy"}`
      : ((route.channelId && channelName.get(route.channelId)) ?? "Deleted channel");
  const scopeOf = (route: Schemas["Route"]) =>
    route.checkId
      ? `Check: ${checks.find((c) => c.id === route.checkId)?.name ?? "?"}`
      : route.projectId
        ? `Project: ${projects.find((p) => p.id === route.projectId)?.name ?? "?"}`
        : route.tags.length
          ? `Tagged ${route.tags.join(", ")}`
          : "Every check";
  const whenOf = (route: Schemas["Route"]) =>
    route.events.map(statusLabel).join(", ") +
    (route.remindMinutes ? `; reminds every ${route.remindMinutes} min` : "");

  return (
    <>
      <PageHeader
        title="Alerts"
        description="Channels say where incidents are announced, escalation policies who is paged when, and routes which checks go where."
        actions={
          <Button onClick={() => setChannelDialog({ open: true })}>
            <Plus /> Add channel
          </Button>
        }
      />
      <ChannelDialog
        org={org}
        channel={channelDialog.item}
        open={channelDialog.open}
        onOpenChange={(open) => setChannelDialog((dialog) => ({ ...dialog, open }))}
      />
      <RouteDialog
        org={org}
        channels={channels}
        policies={policies}
        route={routeDialog.item}
        open={routeDialog.open}
        onOpenChange={(open) => setRouteDialog((dialog) => ({ ...dialog, open }))}
      />
      <Section id="channels" title="Channels">
        <DataTable
          label="Channels"
          rows={channels}
          rowKey={(c) => c.id}
          empty={
            <EmptyState
              icon={BellRing}
              title="No alert channels"
              description="Incidents still open, but nobody hears about them. Add Slack, email, PagerDuty or a webhook."
            />
          }
          columns={[
            {
              id: "name",
              header: "Channel",
              grow: true,
              cell: (channel) => (
                <div className="flex min-w-0 flex-col">
                  <span className="truncate font-medium">{channel.name}</span>
                  <span className="truncate type-meta text-faint">{channel.summary}</span>
                </div>
              ),
            },
            {
              id: "kind",
              header: "Kind",
              hideBelow: "sm",
              cell: (channel) => <span className="text-muted-foreground">{kindSpec(channel.kind).label}</span>,
            },
            {
              id: "enabled",
              header: "Enabled",
              cell: (channel) => (
                <Switch
                  checked={channel.enabled}
                  onCheckedChange={() => toggle.mutate(channel)}
                  aria-label={`Send alerts to ${channel.name}`}
                />
              ),
            },
            {
              id: "actions",
              header: <span className="sr-only">Actions</span>,
              cell: (channel) => (
                <div className="flex justify-end gap-1">
                  <Button variant="ghost" size="sm" onClick={() => test.mutate(channel.id)} disabled={test.isPending}>
                    <Send /> Test
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Edit ${channel.name}`}
                    onClick={() => setChannelDialog({ open: true, item: channel })}
                  >
                    <Pencil />
                  </Button>
                  <Confirm
                    title={`Delete ${channel.name}?`}
                    description="Its routes go with it."
                    action="Delete channel"
                    onConfirm={() => remove.mutate(channel.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete ${channel.name}`}>
                      <Trash2 />
                    </Button>
                  </Confirm>
                </div>
              ),
            },
          ]}
        />
      </Section>

      <EscalationPolicies org={org} channels={channels} policies={policies} />

      <Section
        id="routes"
        title="Routes"
        description="A check's incidents go to every channel and escalation policy whose route covers it."
        actions={
          <Button
            variant="outline"
            size="sm"
            disabled={channels.length === 0 && policies.length === 0}
            onClick={() => setRouteDialog({ open: true })}
          >
            <Plus /> Add route
          </Button>
        }
      >
        <DataTable
          label="Routes"
          rows={routes}
          rowKey={(r) => r.id}
          empty={
            <EmptyState
              variant="inline"
              title="No routes."
              description={channels.length ? "Add one to send incidents to a channel." : "Add a channel first."}
            />
          }
          columns={[
            {
              id: "target",
              header: "Sends to",
              cell: (route) => <span className="font-medium">{targetOf(route)}</span>,
            },
            {
              id: "for",
              header: "For",
              grow: true,
              cell: (route) => <span className="truncate">{scopeOf(route)}</span>,
            },
            {
              id: "when",
              header: "When",
              hideBelow: "sm",
              cell: (route) => <span className="text-muted-foreground">{whenOf(route)}</span>,
            },
            {
              id: "actions",
              header: <span className="sr-only">Actions</span>,
              cell: (route) => (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Edit the route to ${targetOf(route)}`}
                    onClick={() => setRouteDialog({ open: true, item: route })}
                  >
                    <Pencil />
                  </Button>
                  <Confirm
                    title="Delete this route?"
                    description={`${targetOf(route)} stops hearing about ${scopeOf(route).toLowerCase()}.`}
                    action="Delete route"
                    onConfirm={() => removeRoute.mutate(route.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label="Delete route">
                      <Trash2 />
                    </Button>
                  </Confirm>
                </div>
              ),
            },
          ]}
        />
      </Section>

      <Section
        id="deliveries"
        title="Deliveries"
        description="Failed deliveries retry with backoff for about two hours."
      >
        <DataTable
          label="Deliveries"
          density="compact"
          rows={deliveries.data?.items}
          loading={deliveries.isPending}
          error={deliveries.error}
          onRetry={() => void deliveries.refetch()}
          rowKey={(d) => d.id}
          empty={<EmptyState variant="inline" title="Nothing delivered yet." description="Send a test to see one." />}
          columns={[
            { id: "channel", header: "Channel", cell: (d) => d.channelName },
            { id: "event", header: "Event", cell: (d) => statusLabel(d.event) },
            {
              id: "status",
              header: "Status",
              grow: true,
              cell: (d) => (
                <div className="flex min-w-0 items-center gap-3">
                  <StatusBadge status={d.status} />
                  {d.lastError && <span className="truncate type-meta text-bad-foreground">{d.lastError}</span>}
                </div>
              ),
            },
            {
              id: "when",
              header: "When",
              align: "end",
              cell: (d) => <Timestamp iso={d.createdAt} className="text-muted-foreground" />,
            },
          ]}
        />
      </Section>
    </>
  );
}
