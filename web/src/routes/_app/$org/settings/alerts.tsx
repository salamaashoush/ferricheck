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
  keys,
  projectsQuery,
  routesQuery,
} from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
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
import { Field, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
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

type RouteValues = { channelId: string; scope: string; events: string[] };

function RouteForm({
  org,
  channels,
  route,
  onDone,
}: {
  org: string;
  channels: Schemas["Channel"][];
  route?: Schemas["Route"];
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: {
      channelId: route?.channelId ?? channels[0]?.id ?? "",
      scope: route?.checkId ? `check:${route.checkId}` : route?.projectId ? `project:${route.projectId}` : "all",
      events: route?.events ?? ["opened", "resolved"],
    } satisfies RouteValues as RouteValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      const body = {
        channelId: value.channelId,
        projectId: value.scope.startsWith("project:") ? value.scope.slice(8) : null,
        checkId: value.scope.startsWith("check:") ? value.scope.slice(6) : null,
        events: value.events,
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
        setError(placeError(form, cause));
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
        <form.Field name="channelId">
          {(field) => (
            <Field>
              <FieldLabel>Channel</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Channel">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {channels.map((c) => (
                    <SelectItem key={c.id} value={c.id}>
                      {c.name}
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
  route,
  open,
  onOpenChange,
}: {
  org: string;
  channels: Schemas["Channel"][];
  route?: Schemas["Route"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{route ? "Edit route" : "Route incidents to a channel"}</DialogTitle>
          <DialogDescription>Which checks' incidents the channel hears about, and when.</DialogDescription>
        </DialogHeader>
        <RouteForm
          key={route?.id ?? "new"}
          org={org}
          channels={channels}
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
  const scopeOf = (route: Schemas["Route"]) =>
    route.checkId
      ? `Check: ${checks.find((c) => c.id === route.checkId)?.name ?? "?"}`
      : route.projectId
        ? `Project: ${projects.find((p) => p.id === route.projectId)?.name ?? "?"}`
        : "Every check";

  return (
    <>
      <PageHeader
        title="Alerts"
        description="Channels say where incidents are announced; routes say which checks go where."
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

      <Section
        id="routes"
        title="Routes"
        description="A check's incidents go to every channel whose route covers it."
        actions={
          <Button
            variant="outline"
            size="sm"
            disabled={channels.length === 0}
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
              id: "channel",
              header: "Channel",
              cell: (route) => (
                <span className="font-medium">{channelName.get(route.channelId) ?? "Deleted channel"}</span>
              ),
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
              cell: (route) => (
                <span className="text-muted-foreground">{route.events.map(statusLabel).join(", ")}</span>
              ),
            },
            {
              id: "actions",
              header: <span className="sr-only">Actions</span>,
              cell: (route) => (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Edit the route to ${channelName.get(route.channelId) ?? "a deleted channel"}`}
                    onClick={() => setRouteDialog({ open: true, item: route })}
                  >
                    <Pencil />
                  </Button>
                  <Confirm
                    title="Delete this route?"
                    description={`${channelName.get(route.channelId) ?? "The channel"} stops hearing about ${scopeOf(route).toLowerCase()}.`}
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
