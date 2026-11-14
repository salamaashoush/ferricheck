import { Link } from "@tanstack/react-router";
import { ArrowUpRight } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import type { Suite, SuiteAttempt, SuiteRunSummary } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { Panel } from "#/components/app/page";
import { VideoPlayer } from "#/components/app/run/video-player";
import { DOT, StatusBadge, TEXT } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";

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
    { key: "muted", value: counts.muted, className: DOT.neutral },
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

/** How long a run took or has taken; nothing for one no runner started. */
export function SuiteDuration({ run }: { run: Pick<SuiteRunSummary, "startedAt" | "finishedAt"> }) {
  if (!run.startedAt) return <span className="text-faint">—</span>;
  return <Elapsed from={run.startedAt} to={run.finishedAt ?? null} />;
}

/** A run's status as shown: queued until a runner starts it, Failing while it runs with a test failed. */
export function suiteRunStatus(run: Pick<SuiteRunSummary, "status" | "failing" | "startedAt">): string {
  if (run.status !== "running") return run.status;
  if (!run.startedAt) return "queued";
  return run.failing ? "failing" : "running";
}

/**
 * What names a run: its commit's subject, else the short commit, else the
 * random end of its id, since a UUIDv7's start is its creation time and
 * runs started together share it.
 */
export function suiteRunName(run: Pick<SuiteRunSummary, "id" | "ci">): string {
  if (run.ci.message) return run.ci.message;
  if (run.ci.commit) return `Run ${run.ci.commit.slice(0, 7)}`;
  return `Run ${run.id.slice(-8)}`;
}

/** Who or what stopped a run, beside its status. */
export function stoppedBy(run: Pick<SuiteRunSummary, "stoppedBy">): string | null {
  const by = run.stoppedBy;
  if (!by) return null;
  switch (by.kind) {
    case "ci":
      return "by CI";
    case "max_failures":
      return "at its failure limit";
    default:
      return by.name ? `by ${by.name}` : null;
  }
}

/** A run's tests in one phrase: what failed, else what passed. */
export function testsSummary(counts: Schemas["SuiteCounts"]): string {
  if (counts.failed > 0) return `${count(counts.failed)} failed`;
  if (counts.pending > 0 && counts.passed + counts.flaky === 0) return `${count(counts.total)} pending`;
  return `${count(counts.passed + counts.flaky)} passed`;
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
  showSuite = true,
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
  /** Off on a suite's own page, which names the suite already. */
  showSuite?: boolean;
}) {
  const columns: Column<SuiteRunSummary>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (run) => <StatusBadge status={suiteRunStatus(run)} />,
    },
    {
      id: "run",
      header: "Run",
      grow: true,
      cell: (run) => (
        <Link
          to="/$org/$project/suites/$suiteId/runs/$runId"
          params={{ org, project: run.projectSlug, suiteId: run.suite.id, runId: run.id }}
          className={`block min-w-0 truncate ${rowLink}`}
        >
          {suiteRunName(run)}
        </Link>
      ),
    },
    {
      id: "commit",
      header: "Commit",
      width: "w-24",
      hideBelow: "md",
      cell: (run) =>
        run.ci.commit && <span className="font-mono type-meta text-muted-foreground">{run.ci.commit.slice(0, 7)}</span>,
    },
    {
      id: "branch",
      header: "Branch",
      width: "w-40 max-w-40",
      hideBelow: "sm",
      cell: (run) => run.ci.branch && <Truncate className="text-muted-foreground">{run.ci.branch}</Truncate>,
    },
    ...(showSuite
      ? [
          {
            id: "suite",
            header: "Suite",
            width: "w-48 max-w-48",
            hideBelow: "lg",
            cell: (run) => (
              <Link
                to="/$org/$project/suites/$suiteId"
                params={{ org, project: run.projectSlug, suiteId: run.suite.id }}
                className={`block truncate text-muted-foreground hover:text-foreground ${aboveRowLink}`}
              >
                <Truncate>{run.suite.name}</Truncate>
              </Link>
            ),
          } satisfies Column<SuiteRunSummary>,
        ]
      : []),
    ...(projectColumn ? [projectColumn] : []),
    {
      id: "tests",
      header: "Tests",
      align: "end",
      width: "w-28",
      cell: (run) => (
        <span className={run.counts.failed > 0 ? TEXT.bad : "text-muted-foreground"}>{testsSummary(run.counts)}</span>
      ),
    },
    { id: "duration", header: "Duration", align: "end", hideBelow: "sm", cell: (run) => <SuiteDuration run={run} /> },
    {
      id: "created",
      header: "Started",
      align: "end",
      cell: (run) => <Timestamp iso={run.createdAt} className="text-muted-foreground" />,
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

/** A suite's status: its default branch's latest verdict, or No runs. */
export function suiteStatus(suite: Pick<Suite, "status" | "latestRun">): string {
  if (suite.latestRun?.failing) return "failing";
  return suite.status;
}

export function suiteStatusLabel(status: string): string | undefined {
  return status === "none" ? "No runs" : undefined;
}

export function SuitesTable({
  org,
  suites,
  loading,
  error,
  onRetry,
  empty,
  projectColumn,
}: {
  org: string;
  suites: Suite[] | undefined;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  empty: ReactNode;
  projectColumn?: Column<Suite>;
}) {
  const columns: Column<Suite>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (suite) => {
        const status = suiteStatus(suite);
        return <StatusBadge status={status} label={suiteStatusLabel(status)} />;
      },
    },
    {
      id: "suite",
      header: "Suite",
      grow: true,
      cell: (suite) => (
        <Link
          to="/$org/$project/suites/$suiteId"
          params={{ org, project: suite.projectSlug, suiteId: suite.id }}
          className={`block min-w-0 truncate ${rowLink}`}
        >
          {suite.name}
        </Link>
      ),
    },
    {
      id: "source",
      header: "Source",
      width: "w-56 max-w-56",
      hideBelow: "md",
      cell: (suite) => <Truncate className="font-mono type-meta text-muted-foreground">{suite.source}</Truncate>,
    },
    ...(projectColumn ? [projectColumn] : []),
    {
      id: "pass",
      header: "Pass rate",
      align: "end",
      hideBelow: "sm",
      cell: (suite) => (suite.passRate == null ? null : percent(suite.passRate * 100)),
    },
    {
      id: "flaky",
      header: "Flaky",
      align: "end",
      hideBelow: "sm",
      cell: (suite) => <Tally value={suite.flakyTests} tone="warn" />,
    },
    {
      id: "median",
      header: "Median",
      align: "end",
      hideBelow: "lg",
      cell: (suite) => (suite.medianMs == null ? null : ms(suite.medianMs)),
    },
    {
      id: "last",
      header: "Last run",
      align: "end",
      cell: (suite) => (suite.lastRunAt ? <Timestamp iso={suite.lastRunAt} className="text-muted-foreground" /> : null),
    },
  ];
  return (
    <DataTable
      label="Suites"
      rows={suites}
      rowKey={(suite) => suite.id}
      loading={loading}
      error={error}
      onRetry={onRetry}
      columns={columns}
      empty={empty}
      skeletonRows={4}
    />
  );
}
