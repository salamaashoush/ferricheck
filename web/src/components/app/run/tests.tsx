import { Link } from "@tanstack/react-router";
import { cn } from "cn";
import type { SuiteAttempt, SuiteTest } from "#/api/queries";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { StatusBadge, StatusDot, TEXT, toneOf } from "#/components/app/status";
import { Attempts } from "#/components/app/suites";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { count, ms } from "#/lib/format";
import { testTitle } from "#/lib/suites";

/**
 * A browser check run's tests, each with its attempts across the run's
 * retry chain and the trace, video and screenshot kept for each.
 */
export function RunTests({
  org,
  project,
  runId,
  checkId,
  tests,
  selected,
  onSelect,
  locationName,
}: {
  org: string;
  project: string;
  runId: string;
  /** The check whose tests these are, whose page holds each test's history. */
  checkId: string;
  tests: SuiteTest[];
  selected: string | undefined;
  onSelect: (testId: string | undefined) => void;
  locationName: (id: string | null | undefined) => string;
}) {
  const open = tests.find((test) => test.testId === selected);
  const retried = tests.some((test) => test.attempts.length > 1);
  const artifactUrl = (attempt: SuiteAttempt, name: string) =>
    `/api/v1/orgs/${org}/projects/${project}/runs/${attempt.runId ?? runId}/artifacts/${name}`;
  const describe = (attempt: SuiteAttempt) => (
    <>
      {locationName(attempt.locationId)}
      {attempt.runId === runId
        ? ", this run"
        : attempt.runId && (
            <>
              {", "}
              <Link
                to="/$org/$project/runs/$runId"
                params={{ org, project, runId: attempt.runId }}
                className="text-link hover:underline"
              >
                view run
              </Link>
            </>
          )}
    </>
  );
  const columns: Column<SuiteTest>[] = [
    { id: "outcome", header: "Outcome", width: "w-28", cell: (test) => <StatusBadge status={test.outcome} /> },
    {
      id: "test",
      header: "Test",
      grow: true,
      cell: (test) => (
        <button
          type="button"
          onClick={() => onSelect(test.testId)}
          className={cn("block max-w-full truncate", rowLink)}
        >
          {testTitle(test.titlePath)}
        </button>
      ),
    },
    {
      id: "error",
      header: "Failure",
      hideBelow: "lg",
      width: "w-96 max-w-96",
      cell: (test) =>
        test.error && test.outcome !== "passed" && test.outcome !== "flaky" ? (
          <Truncate className={TEXT.bad}>{test.error.split("\n")[0]}</Truncate>
        ) : null,
    },
    {
      id: "attempts",
      header: "Attempts",
      align: "end",
      hideBelow: "sm",
      cell: (test) => (test.attempts.length > 1 ? count(test.attempts.length) : null),
    },
    { id: "duration", header: "Duration", align: "end", cell: (test) => ms(test.durationMs) },
  ];
  return (
    <>
      <PanelToolbar
        description={
          retried
            ? "Each test with its attempts across this run's retries. Select one for its files."
            : "Select a test for its files and its history."
        }
      />
      <DataTable label="Tests" density="compact" rows={tests} rowKey={(test) => test.testId} columns={columns} />
      <Sheet open={!!open} onOpenChange={(next) => !next && onSelect(undefined)}>
        <SheetContent className="w-full overflow-y-auto sm:max-w-xl">
          {open && (
            <>
              <SheetHeader>
                <SheetTitle className="flex items-center gap-2">
                  <StatusDot tone={toneOf(open.outcome)} />
                  {testTitle(open.titlePath)}
                </SheetTitle>
                <SheetDescription className="font-mono type-meta">
                  {open.line ? `${open.file}:${open.line}` : open.file}
                </SheetDescription>
              </SheetHeader>
              <div className="flex flex-col gap-4 px-4 pb-6">
                <Attempts attempts={open.attempts} artifactUrl={artifactUrl} describe={describe} />
                <Button variant="outline" size="sm" className="self-start" asChild>
                  <Link
                    to="/$org/$project/checks/$checkId/tests/$testId"
                    params={{ org, project, checkId, testId: open.testId }}
                  >
                    History across runs
                  </Link>
                </Button>
              </div>
            </>
          )}
        </SheetContent>
      </Sheet>
    </>
  );
}
