import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, Send, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, checksQuery, deliveriesQuery, keys, projectsQuery, routesQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { Page, PageHeader } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Checkbox } from "#/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "#/components/ui/dialog";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago } from "#/lib/format";

type ChannelConfig = Schemas["ChannelConfig"];
type Kind = ChannelConfig["kind"];

export const Route = createFileRoute("/_app/$org/settings/alerts")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(routesQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Alerts · ferricheck" }] }),
  component: Alerts,
});

const KINDS: { value: Kind; label: string; field: string; placeholder: string; hint?: string }[] = [
  {
    value: "slack",
    label: "Slack",
    field: "webhookUrl",
    placeholder: "https://hooks.slack.com/services/…",
    hint: "An incoming webhook URL.",
  },
  {
    value: "email",
    label: "Email",
    field: "to",
    placeholder: "oncall@example.com, team@example.com",
    hint: "Comma separated, up to 20.",
  },
  {
    value: "pagerduty",
    label: "PagerDuty",
    field: "routingKey",
    placeholder: "32-character integration key",
    hint: "Events API v2 routing key; incidents open, acknowledge and resolve in PagerDuty too.",
  },
  {
    value: "webhook",
    label: "Webhook",
    field: "url",
    placeholder: "https://example.com/hooks/ferricheck",
    hint: "Receives JSON; set a secret to sign requests.",
  },
  {
    value: "discord",
    label: "Discord",
    field: "webhookUrl",
    placeholder: "https://discord.com/api/webhooks/…",
  },
  {
    value: "teams",
    label: "Microsoft Teams",
    field: "webhookUrl",
    placeholder: "https://….webhook.office.com/…",
  },
];

function buildConfig(kind: Kind, value: string, secret: string): ChannelConfig {
  switch (kind) {
    case "email":
      return {
        kind,
        to: value
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
      };
    case "pagerduty":
      return { kind, routingKey: value.trim() };
    case "webhook":
      return { kind, url: value.trim(), secret: secret.trim() || null };
    default:
      return { kind, webhookUrl: value.trim() };
  }
}

function NewChannel({ org }: { org: string }) {
  const [open, setOpen] = useState(false);
  const [kind, setKind] = useState<Kind>("slack");
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [secret, setSecret] = useState("");
  const [routeAll, setRouteAll] = useState(true);
  const spec = KINDS.find((k) => k.value === kind)!;
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/channels", {
          params: { path: { org } },
          body: {
            name: name || spec.label,
            config: buildConfig(kind, value, secret),
            routeAll,
            enabled: true,
          },
        }),
      ),
    {
      success: "Channel added; send a test to make sure it works",
      invalidates: [
        [...keys.org(org), "channels"],
        [...keys.org(org), "alert-routes"],
      ],
      onSuccess: () => {
        setOpen(false);
        setName("");
        setValue("");
        setSecret("");
      },
    },
  );
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button>
          <Plus /> Add channel
        </Button>
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Add an alert channel</DialogTitle>
          <DialogDescription>Where incidents are announced. Credentials are encrypted at rest.</DialogDescription>
        </DialogHeader>
        <FieldGroup>
          <Field>
            <FieldLabel>Kind</FieldLabel>
            <Select value={kind} onValueChange={(v) => setKind(v as Kind)}>
              <SelectTrigger>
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
          <Field>
            <FieldLabel htmlFor="channel-name">Name</FieldLabel>
            <Input
              id="channel-name"
              placeholder={`${spec.label} on-call`}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="channel-value">
              {kind === "email" ? "Recipients" : kind === "pagerduty" ? "Routing key" : "URL"}
            </FieldLabel>
            <Input
              id="channel-value"
              placeholder={spec.placeholder}
              value={value}
              onChange={(e) => setValue(e.target.value)}
            />
            {spec.hint && <FieldDescription>{spec.hint}</FieldDescription>}
          </Field>
          {kind === "webhook" && (
            <Field>
              <FieldLabel htmlFor="channel-secret">Signing secret</FieldLabel>
              <Input id="channel-secret" type="password" value={secret} onChange={(e) => setSecret(e.target.value)} />
              <FieldDescription>
                Requests carry <code>X-Ferricheck-Signature: t=…,v1=…</code>, an HMAC-SHA256 of <code>t.body</code>.
              </FieldDescription>
            </Field>
          )}
          <Field orientation="horizontal">
            <Checkbox id="route-all" checked={routeAll} onCheckedChange={(v) => setRouteAll(v === true)} />
            <FieldLabel htmlFor="route-all">Send every check's incidents here</FieldLabel>
          </Field>
        </FieldGroup>
        <DialogFooter>
          <Button onClick={() => create.mutate(undefined)} disabled={!value.trim() || create.isPending}>
            Add channel
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function NewRoute({ org, channels }: { org: string; channels: Schemas["Channel"][] }) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const [open, setOpen] = useState(false);
  const [channel, setChannel] = useState(channels[0]?.id ?? "");
  const [scope, setScope] = useState("all");
  const [events, setEvents] = useState<string[]>(["opened", "resolved"]);
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/alert-routes", {
          params: { path: { org } },
          body: {
            channelId: channel,
            projectId: scope.startsWith("project:") ? scope.slice(8) : null,
            checkId: scope.startsWith("check:") ? scope.slice(6) : null,
            events,
          },
        }),
      ),
    {
      success: "Route added",
      invalidates: [[...keys.org(org), "alert-routes"]],
      onSuccess: () => setOpen(false),
    },
  );
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button variant="outline" size="sm" disabled={channels.length === 0}>
          <Plus /> Add route
        </Button>
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Route incidents to a channel</DialogTitle>
        </DialogHeader>
        <FieldGroup>
          <Field>
            <FieldLabel>Channel</FieldLabel>
            <Select value={channel} onValueChange={setChannel}>
              <SelectTrigger>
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
          <Field>
            <FieldLabel>For</FieldLabel>
            <Select value={scope} onValueChange={setScope}>
              <SelectTrigger>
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
          <Field>
            <FieldLabel>When</FieldLabel>
            <div className="flex gap-4">
              {["opened", "acknowledged", "resolved"].map((event) => (
                <label key={event} className="flex items-center gap-2 text-sm capitalize">
                  <Checkbox
                    checked={events.includes(event)}
                    onCheckedChange={(checked) =>
                      setEvents(checked ? [...events, event] : events.filter((e) => e !== event))
                    }
                  />
                  {event}
                </label>
              ))}
            </div>
          </Field>
        </FieldGroup>
        <DialogFooter>
          <Button
            onClick={() => create.mutate(undefined)}
            disabled={!channel || events.length === 0 || create.isPending}
          >
            Add route
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function Alerts() {
  const { org } = Route.useParams();
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const { data: routes } = useSuspenseQuery(routesQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const deliveries = useQuery(deliveriesQuery(org));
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
    <Page className="max-w-5xl">
      <PageHeader
        title="Alerts"
        description="Channels say where incidents are announced; routes say which checks go where."
        actions={<NewChannel org={org} />}
      />
      <div className="flex flex-col gap-6">
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Channels</CardTitle>
          </CardHeader>
          <CardContent>
            {channels.length === 0 ? (
              <p className="py-6 text-center text-sm text-muted-foreground">
                No channels yet. Incidents still open, but nobody hears about them.
              </p>
            ) : (
              <Table>
                <TableBody>
                  {channels.map((channel) => (
                    <TableRow key={channel.id}>
                      <TableCell>
                        <div className="font-medium">{channel.name}</div>
                        <div className="text-xs text-muted-foreground">{channel.summary}</div>
                      </TableCell>
                      <TableCell>
                        <Badge variant="outline">
                          {KINDS.find((k) => k.value === channel.kind)?.label ?? channel.kind}
                        </Badge>
                      </TableCell>
                      <TableCell>
                        <Switch
                          checked={channel.enabled}
                          onCheckedChange={() => toggle.mutate(channel)}
                          aria-label="Enabled"
                        />
                      </TableCell>
                      <TableCell className="text-right">
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => test.mutate(channel.id)}
                          disabled={test.isPending}
                        >
                          <Send /> Test
                        </Button>
                        <Confirm
                          title={`Delete ${channel.name}?`}
                          description="Its routes go with it."
                          onConfirm={() => remove.mutate(channel.id)}
                        >
                          <Button variant="ghost" size="icon-sm" aria-label="Delete">
                            <Trash2 />
                          </Button>
                        </Confirm>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )}
          </CardContent>
        </Card>

        <Card>
          <CardHeader className="flex flex-row items-center justify-between">
            <div>
              <CardTitle className="text-base">Routes</CardTitle>
              <CardDescription>A check's incidents go to every channel whose route covers it.</CardDescription>
            </div>
            <NewRoute org={org} channels={channels} />
          </CardHeader>
          <CardContent>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Channel</TableHead>
                  <TableHead>For</TableHead>
                  <TableHead>When</TableHead>
                  <TableHead className="w-10" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {routes.map((route) => (
                  <TableRow key={route.id}>
                    <TableCell className="font-medium">{channelName.get(route.channelId)}</TableCell>
                    <TableCell>{scopeOf(route)}</TableCell>
                    <TableCell className="capitalize text-muted-foreground">{route.events.join(", ")}</TableCell>
                    <TableCell>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        onClick={() => removeRoute.mutate(route.id)}
                        aria-label="Delete route"
                      >
                        <Trash2 />
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle className="text-base">Deliveries</CardTitle>
            <CardDescription>Failed deliveries retry with backoff for about two hours.</CardDescription>
          </CardHeader>
          <CardContent>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Channel</TableHead>
                  <TableHead>Event</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead className="text-right">When</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {(deliveries.data?.items ?? []).map((delivery) => (
                  <TableRow key={delivery.id}>
                    <TableCell>{delivery.channelName}</TableCell>
                    <TableCell className="capitalize">{delivery.event}</TableCell>
                    <TableCell>
                      <StatusBadge status={delivery.status === "pending" ? "pending" : delivery.status} />
                      {delivery.lastError && (
                        <div className="mt-1 max-w-sm truncate text-xs text-destructive">{delivery.lastError}</div>
                      )}
                    </TableCell>
                    <TableCell className="text-right text-muted-foreground">{ago(delivery.createdAt)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
