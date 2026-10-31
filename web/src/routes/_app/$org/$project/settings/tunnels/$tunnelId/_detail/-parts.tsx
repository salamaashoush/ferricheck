import { Link } from "@tanstack/react-router";
import type { TunnelStream } from "#/api/queries";
import type { Column } from "#/components/app/data-table";
import { size } from "#/components/app/run/common";
import { StatusBadge, outcomeStatus } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { ms } from "#/lib/format";

const JOB_KINDS: Record<string, string> = {
  run: "Check",
  trial: "Check test",
  suite: "Suite run",
  session: "Session",
};

function StreamJob({ org, project, stream }: { org: string; project: string; stream: TunnelStream }) {
  const label = stream.checkName
    ? `${JOB_KINDS[stream.jobKind] ?? stream.jobKind} ${stream.checkName}`
    : (JOB_KINDS[stream.jobKind] ?? stream.jobKind);
  const className = "truncate text-link hover:underline";
  if (stream.runId)
    return (
      <Link to="/$org/$project/runs/$runId" params={{ org, project, runId: stream.runId }} className={className}>
        {label}
      </Link>
    );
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

/** Why a refused connection was, in words a person reads. */
function why(stream: TunnelStream): string | null | undefined {
  if (stream.outcome === "refused") return `outside the allowlist: ${stream.error ?? ""}`.trim();
  return stream.error;
}

export function streamColumns(org: string, project: string): Column<TunnelStream>[] {
  return [
    {
      id: "target",
      header: "Target",
      grow: true,
      cell: (stream) => (
        <span className="flex min-w-0 flex-col">
          <span className="truncate font-mono type-meta">
            {stream.port === 0 ? stream.host : `${stream.host}:${stream.port}`}
          </span>
          {why(stream) && (
            <span className="truncate type-meta text-bad-foreground" title={why(stream) ?? undefined}>
              {why(stream)}
            </span>
          )}
        </span>
      ),
    },
    {
      id: "outcome",
      header: "Outcome",
      width: "w-32",
      cell: (stream) => <StatusBadge status={outcomeStatus(stream.outcome)} />,
    },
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
