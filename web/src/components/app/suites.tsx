import { Link } from "@tanstack/react-router";
import { ArrowUpRight } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import type { SuiteAttempt, SuiteRunSummary } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, LoadMore, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { Panel } from "#/components/app/page";
import { VideoPlayer } from "#/components/app/run/video-player";
import { DOT, StatusBadge, TEXT } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { count, ms } from "#/lib/format";

/** A test's title path without its file, which the row shows apart. */
export function testTitle(titlePath: string[]): string {
  return titlePath.length > 1 ? titlePath.slice(1).join(" › ") : (titlePath[0] ?? "");
}

export function SuiteProgress({ counts }: { counts: Schemas["SuiteCounts"] }) {
  const total = Math.max(counts.total, 1);
  const parts = [
    { key: "passed", value: counts.passed, className: "bg-uptime-ok" },
    { key: "flaky", value: counts.flaky, className: DOT.warn },
    { key: "failed", value: counts.failed, className: DOT.bad },
    { key: "skipped", value: counts.skipped, className: DOT.neutral },
  ];
  const settled = counts.total - counts.pending;
  return (
    <div className="flex flex-col gap-1.5">
      <div
        role="progressbar"
        aria-label="Tests finished"
        aria-valuemin={0}
        aria-valuemax={counts.total}
        aria-valuenow={settled}
        className="flex h-2 w-full gap-px overflow-hidden rounded-sm bg-uptime-none"
      >
        {parts
          .filter((part) => part.value > 0)
          .map((part) => (
            <span key={part.key} className={part.className} style={{ width: `${(part.value / total) * 100}%` }} />
          ))}
      </div>
      <span className="type-meta text-faint tabular-nums">
        {counts.pending > 0
          ? `${count(settled)} of ${count(counts.total)} tests finished`
          : `All ${count(counts.total)} tests finished`}
      </span>
    </div>
  );
}

const ARTIFACT_LABEL: Record<string, string> = {
  trace: "Trace",
  screenshot: "Screenshot",
  video: "Video",
  har: "HAR archive",
  error_context: "Error context",
};

/** Where a suite's attempt ran: its unit, a redelivery, the worker. */
function unitOf(attempt: SuiteAttempt): ReactNode {
  return [
    attempt.unit != null && `unit ${attempt.unit}`,
    attempt.delivery > 1 && `delivery ${attempt.delivery}`,
    attempt.runner,
  ]
    .filter(Boolean)
    .join(", ");
}

export function Attempts({
  attempts,
  artifactUrl,
  describe = unitOf,
}: {
  attempts: SuiteAttempt[];
  artifactUrl: (attempt: SuiteAttempt, name: string) => string;
  /** What each attempt's line says about where it ran. */
  describe?: (attempt: SuiteAttempt) => ReactNode;
}) {
  if (attempts.length === 0) {
    return <p className="text-muted-foreground">No attempt has finished yet.</p>;
  }
  return (
    <ol className="flex flex-col gap-3">
      {attempts.map((attempt, index) => (
        <li key={attempt.resultId}>
          <Panel className="flex flex-col gap-3 p-4">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <span className="font-medium">{index === 0 ? "First attempt" : `Retry ${index}`}</span>
              <StatusBadge status={attempt.status} />
              <span className="text-muted-foreground tabular-nums">{ms(attempt.durationMs)}</span>
              <span className="ml-auto type-meta text-faint">{describe(attempt)}</span>
            </div>
            {attempt.error && <CodeBlock code={attempt.error} wrap label="Copy error" />}
            {attempt.artifacts
              .filter((artifact) => artifact.kind === "video")
              .map((artifact) => (
                <VideoPlayer
                  key={artifact.name}
                  src={artifactUrl(attempt, artifact.name)}
                  name={artifact.name}
                  bytes={artifact.size}
                  expiresAt={artifact.expiresAt}
                  label={`the recording of the ${index === 0 ? "first attempt" : `retry ${index}`}`}
                />
              ))}
            {attempt.artifacts.some((artifact) => artifact.kind !== "video") && (
              <div className="flex flex-wrap gap-2">
                {attempt.artifacts
                  .filter((artifact) => artifact.kind !== "video")
                  .map((artifact) => {
                    const url = artifactUrl(attempt, artifact.name);
                    const href = artifact.kind === "trace" ? `/trace/index.html?trace=${encodeURIComponent(url)}` : url;
                    return (
                      <a
                        key={artifact.name}
                        href={href}
                        target="_blank"
                        rel="noreferrer"
                        className={cn(
                          "inline-flex items-center gap-1.5 rounded-md border px-2 py-1 type-meta hover:bg-muted",
                          "focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                        )}
                      >
                        {ARTIFACT_LABEL[artifact.kind ?? ""] ?? artifact.attachment ?? artifact.name}
                        <span className="text-faint tabular-nums">
                          {Math.max(1, Math.round(artifact.size / 1024))} KB
                        </span>
                        <ArrowUpRight className="size-3.5 text-faint" />
                      </a>
                    );
                  })}
              </div>
            )}
          </Panel>
        </li>
      ))}
    </ol>
  );
}

function Tally({ value, tone }: { value: number; tone?: "bad" | "warn" }) {
  if (value === 0) return null;
  return <span className={tone ? TEXT[tone] : undefined}>{count(value)}</span>;
}

export function SuiteDuration({ run }: { run: Pick<SuiteRunSummary, "createdAt" | "startedAt" | "finishedAt"> }) {
  return <Elapsed from={run.startedAt ?? run.createdAt} to={run.finishedAt ?? null} />;
}

/**
 * What names a run in a list: its branch, or outside CI the random end of
 * its id, since a UUIDv7's start is its creation time and runs started
 * together share it.
 */
export function suiteRunName(run: Pick<SuiteRunSummary, "id" | "ci">): string {
  return run.ci.branch ?? `Run ${run.id.slice(-8)}`;
}

export function SuiteRunsTable({
  org,
  runs,
  loading,
  error,
  onRetry,
  empty,
  pages,
  projectColumn,
}: {
  org: string;
  runs: SuiteRunSummary[] | undefined;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  empty: ReactNode;
  pages?: { hasMore: boolean; loading: boolean; onLoad: () => void };
  /** At organization level, the run's project after its name. */
  projectColumn?: Column<SuiteRunSummary>;
}) {
  const columns: Column<SuiteRunSummary>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (run) => <StatusBadge status={run.status} />,
    },
    {
      id: "run",
      header: "Run",
      grow: true,
      cell: (run) => (
        <div className="flex min-w-0 items-baseline gap-3">
          <Link
            to="/$org/$project/suites/$runId"
            params={{ org, project: run.projectSlug, runId: run.id }}
            className={`min-w-0 truncate ${rowLink}`}
          >
            {suiteRunName(run)}
          </Link>
          {run.ci.commit && (
            <span className="shrink-0 font-mono type-meta text-muted-foreground">{run.ci.commit.slice(0, 7)}</span>
          )}
          {run.reason && <span className="hidden truncate text-muted-foreground lg:inline">{run.reason}</span>}
        </div>
      ),
    },
    ...(projectColumn ? [projectColumn] : []),
    { id: "passed", header: "Passed", align: "end", cell: (run) => <Tally value={run.counts.passed} /> },
    {
      id: "failed",
      header: "Failed",
      align: "end",
      cell: (run) => <Tally value={run.counts.failed} tone="bad" />,
    },
    {
      id: "flaky",
      header: "Flaky",
      align: "end",
      hideBelow: "sm",
      cell: (run) => <Tally value={run.counts.flaky} tone="warn" />,
    },
    {
      id: "skipped",
      header: "Skipped",
      align: "end",
      hideBelow: "md",
      cell: (run) => <Tally value={run.counts.skipped} />,
    },
    { id: "duration", header: "Duration", align: "end", cell: (run) => <SuiteDuration run={run} /> },
    {
      id: "created",
      header: "Started",
      hideBelow: "sm",
      cell: (run) => <Timestamp iso={run.createdAt} className="text-muted-foreground" />,
    },
    {
      id: "by",
      header: "By",
      hideBelow: "lg",
      cell: (run) => <span className="text-muted-foreground">{run.createdBy}</span>,
    },
  ];
  return (
    <DataTable
      label="Suite runs"
      rows={runs}
      rowKey={(run) => run.id}
      loading={loading}
      error={error}
      onRetry={onRetry}
      columns={columns}
      empty={empty}
      skeletonRows={8}
      footer={
        pages &&
        runs && <LoadMore shown={runs.length} hasMore={pages.hasMore} loading={pages.loading} onLoad={pages.onLoad} />
      }
    />
  );
}
