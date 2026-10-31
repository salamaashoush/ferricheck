import { Link, Outlet, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import { MoreHorizontal, Pencil, Power, Send, Trash2 } from "lucide-react";
import type { Schemas } from "#/api/client";
import { channelQuery } from "#/api/queries";
import {
  ChannelDialog,
  DELETE_CHANNEL,
  kindSpec,
  useChannelActions,
  usedByText,
} from "#/components/app/alert-channels";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import { DetailTabs, PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { CopyButton } from "#/components/app/code-block";
import { Page, PageHeader, Panel } from "#/components/app/page";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";

type Detail = Schemas["ChannelDetail"];

/** Where an incident tool sends back what happens there, and whether it does. */
function Inbound({ inbound, kind }: { inbound: NonNullable<Detail["inbound"]>; kind: string }) {
  const tool = kindSpec(kind).label;
  return (
    <Panel className="flex flex-col gap-3 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="type-body font-medium">Acknowledgements and resolutions from {tool}</h2>
        {inbound.configured ? (
          inbound.receivedAt ? (
            <span className="type-meta text-muted-foreground">
              Last heard <Timestamp iso={inbound.receivedAt} />
            </span>
          ) : (
            <StatusBadge status="untested" label="Nothing heard yet" />
          )
        ) : (
          <StatusBadge status="off" label="Not set up" />
        )}
      </div>
      <p className="type-meta text-muted-foreground">
        {inbound.configured
          ? `Acknowledging or resolving the alert in ${tool} does the same to the incident here.`
          : `Give ${tool}'s webhook this address, then add its signing secret under Edit, so acknowledging or resolving there does the same here.`}
      </p>
      <div className="flex items-center gap-2">
        <code className="min-w-0 flex-1 truncate rounded-md border bg-sunken px-2.5 py-1.5 font-mono type-meta">
          {inbound.url}
        </code>
        <CopyButton value={inbound.url} label="Copy address" />
      </div>
    </Panel>
  );
}

/** The one thing about the channel that needs a look, if anything does. */
function Condition({
  channel,
  manage,
  onTest,
  onToggle,
  onRestore,
}: {
  channel: Detail;
  manage: boolean;
  onTest: () => void;
  onToggle: () => void;
  onRestore: () => void;
}) {
  if (channel.deletedAt) {
    return (
      <InlineAlert
        tone="neutral"
        title={
          <>
            Deleted <Timestamp iso={channel.deletedAt} />
          </>
        }
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onRestore}>
              Restore channel
            </Button>
          )
        }
      >
        Nothing is sent here. It is purged 30 days after it was deleted, with its deliveries.
      </InlineAlert>
    );
  }
  if (!channel.enabled) {
    return (
      <InlineAlert
        tone="neutral"
        title={channel.disabledReason ? `Switched off: ${channel.disabledReason}` : "Switched off"}
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onToggle}>
              Turn on
            </Button>
          )
        }
      >
        Routes and escalation policies that send here skip it until it is on again.
      </InlineAlert>
    );
  }
  if (channel.health.status === "failing") {
    return (
      <InlineAlert
        tone="bad"
        title={
          <>Failing since {channel.health.since ? <Timestamp iso={channel.health.since} /> : "its last delivery"}</>
        }
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onTest}>
              Send test
            </Button>
          )
        }
      >
        {channel.lastDelivery?.error
          ? `The last delivery got: ${channel.lastDelivery.error}. Admins were told.`
          : "A delivery gave up after its retries. Admins were told."}
      </InlineAlert>
    );
  }
  if (channel.health.status === "untested") {
    return (
      <InlineAlert
        tone="info"
        title="Nothing sent here yet"
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onTest}>
              Send test
            </Button>
          )
        }
      >
        A test alert shows whether it arrives before an incident needs it to.
      </InlineAlert>
    );
  }
  return null;
}

/**
 * One channel: its health and what it was sent, and everything that sends
 * here. Organization-owned, so it has one page whichever project linked to
 * it.
 */
export function ChannelPage({ org, channelId }: { org: string; channelId: string }) {
  const { data: channel } = useSuspenseQuery(channelQuery(org, channelId));
  const manage = channel.can.includes("channels.edit");
  const navigate = useNavigate();
  const { test, toggle, remove, restore } = useChannelActions(org);
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const params = { org, channelId };
  const stats = channel.stats;
  const finished = stats.delivered + stats.failed;
  const uses =
    channel.uses.routes.length +
    channel.uses.policies.length +
    channel.uses.suites.length +
    channel.uses.openIncidents.length;
  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={channel.health.status} className="size-2.5" />}
        title={channel.name}
        meta={[
          <StatusBadge key="health" status={channel.health.status} />,
          kindSpec(channel.kind).label,
          <span key="summary" className="font-mono type-meta">
            {channel.summary}
          </span>,
          usedByText(channel.usedBy) ? `Used by ${usedByText(channel.usedBy)}` : "Used by nothing",
        ]}
        actions={
          manage &&
          !channel.deletedAt && (
            <>
              <Button variant="outline" disabled={test.isPending} onClick={() => test.mutate(channel.id)}>
                <Send /> Send test
              </Button>
              <Button variant="outline" onClick={() => setEditing(true)}>
                <Pencil /> Edit
              </Button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon" aria-label={`More actions for ${channel.name}`}>
                    <MoreHorizontal />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onSelect={() => toggle.mutate(channel)}>
                    <Power /> {channel.enabled ? "Turn off" : "Turn on"}
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
                    <Trash2 /> Delete…
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </>
          )
        }
      />
      <div className="flex flex-col gap-6">
        <Condition
          channel={channel}
          manage={manage}
          onTest={() => test.mutate(channel.id)}
          onToggle={() => toggle.mutate(channel)}
          onRestore={() => restore.mutate(channel.id)}
        />
        {channel.inbound && !channel.deletedAt && <Inbound inbound={channel.inbound} kind={channel.kind} />}
        <StatStrip
          items={[
            { label: "Delivered", value: stats.delivered, sub: "last 7 days" },
            {
              label: "Failed",
              value: stats.failed,
              tone: stats.failed > 0 ? "bad" : undefined,
              sub: stats.notSent > 0 ? `${stats.notSent} not sent on purpose` : "last 7 days",
            },
            {
              label: "Success rate",
              value:
                finished > 0
                  ? `${((stats.delivered / finished) * 100).toFixed(finished === stats.delivered ? 0 : 2)}%`
                  : "–",
              sub: "of finished deliveries",
            },
            {
              label: "p95 latency",
              value: stats.p95LatencyMs != null ? `${stats.p95LatencyMs} ms` : "–",
              sub: "to an answer",
            },
          ]}
        />
      </div>
      <DetailTabs
        label="Channel"
        tabs={[
          { label: "Deliveries", to: "/$org/alerts/channels/$channelId", params },
          { label: "Used by", to: "/$org/alerts/channels/$channelId/used-by", params, count: uses },
        ]}
      >
        <Outlet />
      </DetailTabs>
      {manage && <ChannelDialog org={org} channel={channel} open={editing} onOpenChange={setEditing} />}
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Delete ${channel.name}?`}
        description={DELETE_CHANNEL}
        action="Delete channel"
        onConfirm={async () => {
          await remove.mutateAsync(channel.id);
          await navigate({ to: "/$org/alerts/channels", params: { org } });
        }}
      />
    </Page>
  );
}

type Row = { id: string; kind: "route" | "policy" | "suite" | "incident"; detail: string; to: () => ReactNode };

/** Everything that sends to the channel: what deleting it would leave with nowhere to go. */
export function ChannelUses({ org, channel }: { org: string; channel: Detail }) {
  const rows: Row[] = [
    ...channel.uses.routes.map((route) => ({
      id: route.id,
      kind: "route" as const,
      detail: route.projectSlug ? "Project route" : "Organization route",
      to: () =>
        route.projectSlug ? (
          <Link to="/$org/$project/alerts" params={{ org, project: route.projectSlug }} className={`block ${rowLink}`}>
            <Truncate className="font-medium">{route.covers.charAt(0).toUpperCase() + route.covers.slice(1)}</Truncate>
          </Link>
        ) : (
          <Link to="/$org/alerts" params={{ org }} className={`block ${rowLink}`}>
            <Truncate className="font-medium">{route.covers.charAt(0).toUpperCase() + route.covers.slice(1)}</Truncate>
          </Link>
        ),
    })),
    ...channel.uses.policies.map((policy) => ({
      id: policy.id,
      kind: "policy" as const,
      detail: `Escalation policy, step ${policy.steps.join(", ")}`,
      to: () => (
        <Link to="/$org/alerts/escalation" params={{ org }} className={`block ${rowLink}`}>
          <Truncate className="font-medium">{policy.name}</Truncate>
        </Link>
      ),
    })),
    ...channel.uses.suites.map((suite) => ({
      id: suite.id,
      kind: "suite" as const,
      detail: "Suite it tells when it fails and recovers",
      to: () => (
        <Link
          to="/$org/$project/suites/$suiteId"
          params={{ org, project: suite.projectSlug, suiteId: suite.id }}
          className={`block ${rowLink}`}
        >
          <Truncate className="font-medium">{suite.name}</Truncate>
        </Link>
      ),
    })),
    ...channel.uses.openIncidents.map((incident) => ({
      id: incident.id,
      kind: "incident" as const,
      detail: "Open incident it was paged for",
      to: () => (
        <Link
          to="/$org/$project/incidents/$incidentId"
          params={{ org, project: incident.projectSlug, incidentId: incident.id }}
          className={`block ${rowLink}`}
        >
          <Truncate className="font-medium">{incident.title}</Truncate>
        </Link>
      ),
    })),
  ];
  return (
    <>
      <PanelToolbar description="Everything that sends here: routes, escalation policies, suites and the open incidents it was paged for. While anything does, the channel cannot be deleted." />
      <DataTable
        label="Used by"
        rows={rows}
        rowKey={(row) => `${row.kind}-${row.id}`}
        columns={[
          { id: "name", header: "Name", grow: true, cell: (row) => row.to() },
          {
            id: "what",
            header: "What",
            width: "w-72",
            cell: (row) => <span className="text-muted-foreground">{row.detail}</span>,
          },
        ]}
        empty={
          <EmptyState
            title="Nothing sends here"
            description="No route, escalation policy, suite or open incident uses this channel."
          />
        }
      />
    </>
  );
}
