import { Link } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import { keys, resolveQuery } from "#/api/queries";
import type { Tunnel, TunnelStream } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { size } from "#/components/app/run/common";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { AgentCommand, allowlistOf } from "#/components/app/tunnels";
import { useAction } from "#/hooks/use-action";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Textarea } from "#/components/ui/textarea";
import { ms } from "#/lib/format";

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

/** The project the tunnel is in, which its URL leaves out. */
export function useTunnelProject(org: string, tunnelId: string): string {
  return useSuspenseQuery(resolveQuery(org, "tunnel", tunnelId)).data.projectSlug;
}

const JOB_KINDS: Record<string, string> = {
  run: "Check run",
  trial: "Check test",
  suite: "Suite run",
  session: "Session",
};

function StreamJob({ org, project, stream }: { org: string; project: string; stream: TunnelStream }) {
  const label = JOB_KINDS[stream.jobKind] ?? stream.jobKind;
  const className = "text-link hover:underline";
  if (stream.checkId)
    return (
      <Link
        to="/$org/$project/checks/$checkId"
        params={{ org, project, checkId: stream.checkId }}
        className={className}
      >
        {label}
      </Link>
    );
  if (stream.suiteRunId)
    return (
      <Link to="/$org/$project/suites/$runId" params={{ org, project, runId: stream.suiteRunId }} className={className}>
        {label}
      </Link>
    );
  if (stream.sessionId)
    return (
      <Link
        to="/$org/$project/sessions/$sessionId"
        params={{ org, project, sessionId: stream.sessionId }}
        className={className}
      >
        {label}
      </Link>
    );
  return <span className="text-muted-foreground">{label}</span>;
}

export function streamColumns(org: string, project: string): Column<TunnelStream>[] {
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
    {
      id: "job",
      header: "From",
      hideBelow: "md",
      cell: (stream) => <StreamJob org={org} project={project} stream={stream} />,
    },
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

export function Agents({ tunnel }: { tunnel: Tunnel }) {
  return (
    <SettingsCard
      id="agents"
      title="Connected agents"
      description="Several agents with one token share the tunnel's traffic."
      list={
        <DataTable
          bare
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
              cell: (agent) => (
                <span className="font-mono type-meta text-muted-foreground">{agent.address ?? "—"}</span>
              ),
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
      }
    />
  );
}

export function Allowlist({ org, tunnel }: { org: string; tunnel: Tunnel }) {
  const { draft, setDraft, dirty, commit } = useDraft(tunnel.allowlist.join("\n"));
  const save = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project: tunnel.projectSlug, id: tunnel.id } },
          body: { allowlist: allowlistOf(draft) },
        }),
      ),
    {
      success: "Allowlist saved",
      invalidates: [keys.tunnels(org)],
      onSuccess: (updated) => commit(updated.allowlist.join("\n")),
      inline: true,
    },
  );
  return (
    <SettingsCard
      id="allowlist"
      title="Allowed hosts and ports"
      description="What jobs may reach through the tunnel; anything else is refused before it leaves ferricheck. Connected agents learn a change at once."
      hint="Saved entries show as ferricheck reads them. An empty allowlist reaches nothing."
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(undefined), label: "Save allowlist" }}
      error={save.error}
      errorTitle="Allowlist not saved"
    >
      <Field>
        <FieldLabel htmlFor={`allowlist-${tunnel.id}`}>Entries</FieldLabel>
        <Textarea
          id={`allowlist-${tunnel.id}`}
          rows={Math.max(4, tunnel.allowlist.length + 1)}
          spellCheck={false}
          className="font-mono type-meta"
          placeholder={"localhost:3000\n*.corp.example.com:443,8000-8100\n10.0.0.0/8:*\n[fd00::/8]:443"}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <FieldDescription>
          One host:ports entry per line: a name, a domain and its subdomains as *.example.com, an address or a network,
          then ports, port ranges or * for any.
        </FieldDescription>
      </Field>
    </SettingsCard>
  );
}
