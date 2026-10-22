import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ArrowRightLeft, KeyRound, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import { keys, orgQuery, projectsQuery, tunnelQuery, tunnelStreamsQuery } from "#/api/queries";
import type { Tunnel, TunnelStream } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection, clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { size } from "#/components/app/run/common";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { AgentCommand, TokenReveal, TunnelStatus, allowlistOf } from "#/components/app/tunnels";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { ms } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/tunnels/$tunnelId")({
  loader: async ({ context, params }) => {
    const [tunnel] = await Promise.all([
      context.queryClient.ensureQueryData(tunnelQuery(params.org, params.tunnelId)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]);
    return { crumb: tunnel.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Tunnel"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: TunnelPage,
});

const OUTCOMES: Record<string, { status: string; label: string }> = {
  ok: { status: "passed", label: "Connected" },
  refused: { status: "failed", label: "Refused" },
  unreachable: { status: "failed", label: "Unreachable" },
  no_agent: { status: "degraded", label: "No agent" },
  timeout: { status: "timed_out", label: "Timed out" },
};

function Outcome({ outcome }: { outcome: string }) {
  const known = OUTCOMES[outcome];
  return <StatusBadge status={known?.status ?? outcome} label={known?.label} />;
}

const JOB_KINDS: Record<string, string> = {
  run: "Check run",
  trial: "Check test",
  suite: "Suite run",
  session: "Session",
};

function StreamJob({ org, stream }: { org: string; stream: TunnelStream }) {
  const label = JOB_KINDS[stream.jobKind] ?? stream.jobKind;
  const className = "text-link hover:underline";
  if (stream.checkId)
    return (
      <Link to="/$org/checks/$checkId" params={{ org, checkId: stream.checkId }} className={className}>
        {label}
      </Link>
    );
  if (stream.suiteRunId)
    return (
      <Link to="/$org/suites/$runId" params={{ org, runId: stream.suiteRunId }} className={className}>
        {label}
      </Link>
    );
  if (stream.sessionId)
    return (
      <Link to="/$org/sessions/$sessionId" params={{ org, sessionId: stream.sessionId }} className={className}>
        {label}
      </Link>
    );
  return <span className="text-muted-foreground">{label}</span>;
}

function streamColumns(org: string): Column<TunnelStream>[] {
  return [
    {
      id: "target",
      header: "Target",
      grow: true,
      cell: (stream) => (
        <span className="flex min-w-0 flex-col">
          <span className="truncate font-mono type-meta">{`${stream.host}:${stream.port}`}</span>
          {stream.error && (
            <span className="truncate type-meta text-bad-foreground" title={stream.error}>
              {stream.error}
            </span>
          )}
        </span>
      ),
    },
    { id: "outcome", header: "Outcome", width: "w-32", cell: (stream) => <Outcome outcome={stream.outcome} /> },
    { id: "job", header: "From", hideBelow: "md", cell: (stream) => <StreamJob org={org} stream={stream} /> },
    {
      id: "streams",
      header: "Connections",
      align: "end",
      hideBelow: "sm",
      cell: (stream) => <span className="tabular-nums">{stream.streams}</span>,
    },
    {
      id: "bytes",
      header: "Sent / received",
      align: "end",
      hideBelow: "lg",
      cell: (stream) => (
        <span className="text-muted-foreground tabular-nums">
          {size(stream.bytesUp)} / {size(stream.bytesDown)}
        </span>
      ),
    },
    {
      id: "duration",
      header: "Longest",
      align: "end",
      hideBelow: "lg",
      cell: (stream) => (
        <span className="text-muted-foreground tabular-nums" title={`${ms(stream.durationMs)} in all`}>
          {ms(stream.maxDurationMs)}
        </span>
      ),
    },
    {
      id: "last",
      header: "Last",
      align: "end",
      cell: (stream) => <Timestamp iso={stream.lastAt} className="text-muted-foreground" />,
    },
  ];
}

function Agents({ tunnel }: { tunnel: Tunnel }) {
  return (
    <DataTable
      label="Connected agents"
      rows={tunnel.agents}
      rowKey={(agent) => agent.agentId}
      empty={
        <div className="flex flex-col gap-3 p-4">
          <p>
            <span className="font-medium">No agent is connected.</span>{" "}
            <span className="text-muted-foreground">
              {tunnel.closedAt
                ? "The run ended, so the tunnel takes none."
                : "Jobs through the tunnel fail until one is. Start it on a machine inside the network, with the token shown when the tunnel was made or its token rotated."}
            </span>
          </p>
          {!tunnel.closedAt && !tunnel.ephemeral && <AgentCommand name={tunnel.name} />}
        </div>
      }
      columns={[
        {
          id: "host",
          header: "Agent",
          grow: true,
          cell: (agent) => (
            <span className="flex min-w-0 items-center gap-2">
              <StatusDot status="online" />
              <span className="truncate font-medium">{agent.hostname ?? "Unnamed host"}</span>
            </span>
          ),
        },
        {
          id: "version",
          header: "Version",
          hideBelow: "sm",
          cell: (agent) =>
            agent.version ? (
              <span className="font-mono type-meta text-muted-foreground">v{agent.version}</span>
            ) : (
              <span className="text-faint">Unknown</span>
            ),
        },
        {
          id: "address",
          header: "From",
          hideBelow: "md",
          cell: (agent) => <span className="font-mono type-meta text-muted-foreground">{agent.address ?? "—"}</span>,
        },
        {
          id: "connections",
          header: "Connections",
          align: "end",
          cell: (agent) => <span className="tabular-nums">{agent.connections}</span>,
        },
        {
          id: "since",
          header: "Connected",
          align: "end",
          hideBelow: "sm",
          cell: (agent) => <Timestamp iso={agent.connectedAt} className="text-muted-foreground" />,
        },
      ]}
    />
  );
}

function AllowlistForm({ org, tunnel }: { org: string; tunnel: Tunnel }) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { allowlist: tunnel.allowlist.join("\n") },
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        await unwrap(
          api.PATCH("/api/v1/orgs/{org}/tunnels/{id}", {
            params: { path: { org, id: tunnel.id } },
            body: { allowlist: allowlistOf(value.allowlist) },
          }),
        );
        toast.success("Allowlist saved");
        await queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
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
      <FormSection
        title="Allowlist"
        description="What jobs may reach through the tunnel; anything else is refused before it leaves ferricheck. Connected agents learn a change at once."
        actions={
          <form.AppForm>
            <form.SubmitButton size="sm">Save allowlist</form.SubmitButton>
          </form.AppForm>
        }
      >
        {error && (
          <InlineAlert tone="bad" title="Allowlist not saved">
            {error}
          </InlineAlert>
        )}
        <form.AppField name="allowlist">
          {(field) => (
            <field.TextareaField
              label="Entries"
              rows={Math.max(4, tunnel.allowlist.length + 1)}
              className="font-mono type-meta"
              placeholder={"localhost:3000\n*.corp.example.com:443,8000-8100\n10.0.0.0/8:*\n[fd00::/8]:443"}
              description="One host:ports entry per line: a name, a domain and its subdomains as *.example.com, an address or a network, then ports, port ranges or * for any. Saved entries show as ferricheck reads them. An empty allowlist reaches nothing."
            />
          )}
        </form.AppField>
      </FormSection>
    </form>
  );
}

function TunnelPage() {
  const { org, tunnelId } = Route.useParams();
  const navigate = useNavigate();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, tunnelId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const streams = useQuery(tunnelStreamsQuery(org, tunnelId));
  const [token, setToken] = useState<string>();
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const open = !tunnel.closedAt;
  const project = projects.find((p) => p.id === tunnel.projectId);
  const rotate = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/tunnels/{id}/token", { params: { path: { org, id: tunnelId } } })),
    { success: "Token rotated", invalidates: [keys.tunnels(org)], onSuccess: (rotated) => setToken(rotated.token) },
  );
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/tunnels/{id}", { params: { path: { org, id: tunnelId } } })),
    {
      success: tunnel.ephemeral ? `${tunnel.name} closed` : `${tunnel.name} deleted`,
      invalidates: [keys.tunnels(org)],
      onSuccess: () => {
        if (!tunnel.ephemeral)
          void navigate({ to: "/$org/settings/tunnels", params: { org }, search: { project: tunnel.projectId } });
      },
    },
  );
  return (
    <Narrow>
      <PageHeader
        lead={<StatusDot status={tunnel.closedAt ? "cancelled" : tunnel.connected ? "online" : "offline"} />}
        title={<span className="font-mono">{tunnel.name}</span>}
        meta={[
          <TunnelStatus key="status" tunnel={tunnel} />,
          tunnel.ephemeral && "Opened for one run",
          project?.name,
          !tunnel.ephemeral && `${tunnel.checks} ${tunnel.checks === 1 ? "check" : "checks"}`,
          tunnel.closedAt ? (
            <span key="closed">
              closed <Timestamp iso={tunnel.closedAt} />
            </span>
          ) : (
            <span key="rotated">
              token issued <Timestamp iso={tunnel.tokenRotatedAt} />
            </span>
          ),
        ]}
        actions={
          admin &&
          open && (
            <>
              {!tunnel.ephemeral && (
                <Confirm
                  title={`Rotate the token of ${tunnel.name}?`}
                  description="Agents using the current token are disconnected at once and refused from then on. Start them again with the new one."
                  action="Rotate token"
                  onConfirm={() => rotate.mutate(undefined)}
                >
                  <Button variant="outline" disabled={rotate.isPending}>
                    <KeyRound /> Rotate token
                  </Button>
                </Confirm>
              )}
              <Confirm
                title={tunnel.ephemeral ? `Close ${tunnel.name}?` : `Delete ${tunnel.name}?`}
                description={
                  tunnel.ephemeral
                    ? "Its agent is dropped and the run's jobs reach nothing through it. What it carried stays listed."
                    : "Its agents are dropped and its token stops working. A tunnel checks still use cannot be deleted; move them off it first."
                }
                action={tunnel.ephemeral ? "Close tunnel" : "Delete tunnel"}
                onConfirm={() => remove.mutate(undefined)}
              >
                <Button variant="ghost" className="text-destructive-foreground" disabled={remove.isPending}>
                  <Trash2 /> {tunnel.ephemeral ? "Close" : "Delete"}
                </Button>
              </Confirm>
            </>
          )
        }
      />

      {token && (
        <div className="mb-8">
          <TokenReveal title={`New token for ${tunnel.name}`} name={tunnel.name} token={token} />
        </div>
      )}

      {admin && open ? (
        <AllowlistForm key={tunnel.allowlist.join("\n")} org={org} tunnel={tunnel} />
      ) : (
        <Section id="allowlist" title="Allowlist" description="What jobs may reach through the tunnel.">
          {tunnel.allowlist.length > 0 ? (
            <ul className="flex flex-col gap-1 rounded-lg border bg-card p-4">
              {tunnel.allowlist.map((entry) => (
                <li key={entry} className="font-mono type-meta">
                  {entry}
                </li>
              ))}
            </ul>
          ) : (
            <div className="rounded-lg border bg-card">
              <EmptyState variant="inline" title="Nothing." description="An empty allowlist reaches nothing." />
            </div>
          )}
        </Section>
      )}

      <Section
        id="agents"
        title="Connected agents"
        description="Several agents with one token share the tunnel's traffic."
      >
        <Agents tunnel={tunnel} />
      </Section>

      <Section
        id="streams"
        title="Recent traffic"
        description="What jobs sent through the tunnel, one row per job, target and outcome, newest first."
      >
        <DataTable
          label="Recent traffic"
          density="compact"
          rows={streams.data}
          loading={streams.isPending}
          error={streams.error}
          onRetry={() => void streams.refetch()}
          rowKey={(stream) => `${stream.jobId}-${stream.host}-${stream.port}-${stream.outcome}`}
          columns={streamColumns(org)}
          empty={
            <EmptyState
              icon={ArrowRightLeft}
              title="No traffic yet"
              description={
                tunnel.ephemeral
                  ? "The run's tests have sent nothing through it."
                  : "Checks, suites and sessions that use the tunnel show here once they connect."
              }
            />
          }
        />
      </Section>
    </Narrow>
  );
}
