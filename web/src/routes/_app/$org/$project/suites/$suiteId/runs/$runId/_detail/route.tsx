import { Link, Outlet, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight, ArrowUpRight, MoreHorizontal, RotateCcw, Square } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, suiteRunQuery } from "#/api/queries";
import type { SuiteRun } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { ConfirmDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { ShareButton } from "#/components/app/share-dialog";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { SuiteDuration, SuiteProgress, stoppedBy, suiteRunStatus } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { useAction } from "#/hooks/use-action";
import { count } from "#/lib/format";
import { suiteRunName } from "#/lib/suites";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail")({
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SuiteRunDetail,
});

const MODE: Record<string, string> = { test: "Specs", bdd: "Features" };

const TRIGGER: Record<string, string> = {
  push: "A push",
  pull_request: "A pull request",
  schedule: "A schedule",
  manual: "By hand",
  local: "A terminal",
};

function verdictAlert(run: SuiteRun) {
  const { failed, flaky, muted } = run.counts;
  const mutedNote =
    muted > 0 ? ` ${count(muted)} muted ${muted === 1 ? "test" : "tests"} failed too, which fails nothing.` : "";
  switch (run.status) {
    case "failed":
      return (
        <InlineAlert
          tone="bad"
          title={failed > 0 ? `${count(failed)} ${failed === 1 ? "test" : "tests"} failed` : "Failed"}
        >
          {[
            run.reason,
            run.baseline && failed > 0 && "The Tests tab marks each as new or failing on the default branch too.",
            mutedNote.trim(),
          ]
            .filter(Boolean)
            .join(" ")}
        </InlineAlert>
      );
    case "not_judged":
      return (
        <InlineAlert tone="neutral" title="Not judged: the platform could not run every test">
          {run.reason}
        </InlineAlert>
      );
    case "cancelled":
      return (
        <InlineAlert tone="neutral" title={`Cancelled ${stoppedBy(run) ?? ""}`.trim()}>
          {run.reason}
        </InlineAlert>
      );
    case "passed":
      if (flaky > 0)
        return (
          <InlineAlert tone="warn" title={`Passed, with ${count(flaky)} flaky ${flaky === 1 ? "test" : "tests"}`}>
            They failed first and passed on a retry.{mutedNote}
          </InlineAlert>
        );
      return muted > 0 ? (
        <InlineAlert
          tone="neutral"
          title={`Passed, with ${count(muted)} muted ${muted === 1 ? "failure" : "failures"}`}
        >
          A muted test runs and records its attempts, and fails nothing.
        </InlineAlert>
      ) : null;
    default:
      return run.reason ? <InlineAlert tone="info" title={run.reason} /> : null;
  }
}

/** Where the run's screenshots stand, with the way to their review. */
function ScreenshotsAlert({ org, runId, visual }: { org: string; runId: string; visual: Schemas["VisualSummary"] }) {
  const { project, suiteId } = Route.useParams();
  const outstanding = visual.unreviewed + visual.missing;
  const link = (
    <Link
      to="/$org/$project/suites/$suiteId/runs/$runId/visual"
      params={{ org, project, suiteId, runId }}
      className="inline-flex items-center gap-1 font-medium text-link"
    >
      {outstanding > 0 ? "Review screenshots" : "Open visual review"} <ArrowRight className="size-3.5" />
    </Link>
  );
  if (outstanding > 0)
    return (
      <InlineAlert
        tone={visual.missing > 0 ? "bad" : "warn"}
        title={`${count(outstanding)} ${outstanding === 1 ? "screenshot needs" : "screenshots need"} review`}
        action={link}
      >
        {[
          visual.changed > 0 && `${count(visual.changed)} changed`,
          visual.new > 0 && `${count(visual.new)} new`,
          visual.missing > 0 && `${count(visual.missing)} not taken`,
        ]
          .filter(Boolean)
          .join(", ")}
      </InlineAlert>
    );
  if (visual.rejected > 0)
    return (
      <InlineAlert
        tone="bad"
        title={`${count(visual.rejected)} screenshot ${visual.rejected === 1 ? "change was" : "changes were"} rejected`}
        action={link}
      />
    );
  const changes = visual.changed + visual.new;
  return (
    <InlineAlert
      tone="ok"
      title={
        changes > 0
          ? changes === 1
            ? "The screenshot change is approved"
            : `All ${count(changes)} screenshot changes are approved`
          : visual.total === 1
            ? "The screenshot matches its baseline"
            : `All ${count(visual.total)} screenshots match their baselines`
      }
      action={link}
    />
  );
}

function SuiteRunDetail() {
  const { org, project, suiteId, runId } = Route.useParams();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const running = run.status === "running";
  const mayRun = run.can.includes("suites.run");
  const cancel = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/cancel", {
          params: { path: { org, project, id: runId } },
        }),
      ),
    {
      success: "Suite run cancelled",
      invalidates: [keys.suites(org)],
      onSuccess: () => void queryClient.invalidateQueries({ queryKey: suiteRunQuery(org, project, runId).queryKey }),
    },
  );
  const rerun = useAction(
    (onlyFailed: boolean) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/suite-runs", {
          params: { path: { org, project } },
          body: { rerunOf: runId, onlyFailed, ci: { trigger: "manual" } },
        }),
      ),
    {
      success: (started, onlyFailed) =>
        onlyFailed
          ? `Rerunning ${count(started.counts.total)} ${started.counts.total === 1 ? "test" : "tests"}`
          : "Run started",
      invalidates: [keys.suites(org)],
      onSuccess: (started) =>
        void navigate({
          to: "/$org/$project/suites/$suiteId/runs/$runId",
          params: { org, project, suiteId: started.suite.id, runId: started.id },
        }),
    },
  );
  const failures = run.counts.failed > 0;

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={suiteRunStatus(run)} className="size-2.5" />}
        title={suiteRunName(run)}
        badge={<StatusBadge status={suiteRunStatus(run)} />}
        meta={[
          run.ci.commit && (
            <span key="commit" className="font-mono type-meta">
              {run.ci.commit.slice(0, 7)}
            </span>
          ),
          run.ci.branch && <span key="branch">{run.ci.branch}</span>,
          run.ci.pullRequest && <span key="pr">{`PR #${run.ci.pullRequest}`}</span>,
          run.browser !== "chromium" && <span key="browser">{run.browser}</span>,
          <span key="when">
            Started <Timestamp iso={run.createdAt} />
          </span>,
          <SuiteDuration key="duration" run={run} />,
        ]}
        actions={
          <>
            <ShareButton org={org} project={project} kind="suite_run" objectId={run.id} />
            {mayRun && (
              <>
                {failures && !running && (
                  <Button disabled={rerun.isPending} onClick={() => rerun.mutate(true)}>
                    <RotateCcw /> Rerun failed
                  </Button>
                )}
                {running && (
                  <ConfirmDialog
                    title="Cancel this suite run?"
                    description="No more tests are handed out, and the workers running some stop at once. The run ends without a verdict."
                    action="Cancel run"
                    onConfirm={() => cancel.mutate(undefined)}
                  >
                    <Button variant="outline" disabled={cancel.isPending}>
                      <Square /> Cancel run
                    </Button>
                  </ConfirmDialog>
                )}
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button variant="outline" size="icon" aria-label="More actions">
                      <MoreHorizontal />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end">
                    <DropdownMenuItem disabled={rerun.isPending} onSelect={() => rerun.mutate(false)}>
                      <RotateCcw /> Rerun every test
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </>
            )}
          </>
        }
      />
      <DetailLayout>
        <DetailMain>
          <Section id="progress">
            <div className="flex flex-col gap-3">
              {verdictAlert(run)}
              {run.visual && <ScreenshotsAlert org={org} runId={runId} visual={run.visual} />}
              <SuiteProgress counts={run.counts} />
              <StatStrip
                items={[
                  { label: "Passed", value: count(run.counts.passed), sub: `of ${count(run.counts.total)} tests` },
                  {
                    label: "Failed",
                    value: count(run.counts.failed),
                    tone: run.counts.failed > 0 ? "bad" : undefined,
                  },
                  {
                    label: "Flaky",
                    value: count(run.counts.flaky),
                    tone: run.counts.flaky > 0 ? "warn" : undefined,
                    sub: "Failed, then passed on a retry",
                  },
                  run.counts.muted > 0
                    ? { label: "Muted", value: count(run.counts.muted), sub: "Failed, failing nothing" }
                    : {
                        label: running ? "Pending" : "Skipped",
                        value: count(running ? run.counts.pending : run.counts.skipped),
                      },
                ]}
              />
            </div>
          </Section>
          <DetailTabs
            label="Suite run"
            tabs={[
              {
                label: "Tests",
                to: "/$org/$project/suites/$suiteId/runs/$runId",
                params: { org, project, suiteId, runId },
                count: run.counts.total,
              },
              {
                label: "Units",
                to: "/$org/$project/suites/$suiteId/runs/$runId/units",
                params: { org, project, suiteId, runId },
                count: run.units.length,
              },
            ]}
          >
            <Outlet />
          </DetailTabs>
        </DetailMain>
        <DetailRail>
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  {
                    label: "Suite",
                    value: (
                      <Link
                        to="/$org/$project/suites/$suiteId"
                        params={{ org, project, suiteId }}
                        className="text-link hover:underline"
                      >
                        {run.suite.name}
                      </Link>
                    ),
                  },
                  ...(run.environment
                    ? [
                        {
                          label: "Environment",
                          value: (
                            <Link
                              to="/$org/$project/variables/environments"
                              params={{ org, project }}
                              className="text-link hover:underline"
                            >
                              {run.environment}
                            </Link>
                          ),
                        },
                      ]
                    : []),
                  {
                    label: "Location",
                    value: (
                      <Link
                        to="/$org/locations/$locationId"
                        params={{ org, locationId: run.location.id }}
                        className="text-link hover:underline"
                      >
                        {run.location.name}
                      </Link>
                    ),
                  },
                  ...(run.tunnel
                    ? [
                        {
                          label: "Tunnel",
                          value: (
                            <Link
                              to="/$org/$project/tunnels/$tunnelId"
                              params={{ org, project, tunnelId: run.tunnel.id }}
                              className="text-link hover:underline"
                            >
                              {run.tunnel.name}
                            </Link>
                          ),
                        },
                      ]
                    : []),
                  ...(run.trustPolicy
                    ? [
                        {
                          label: "Trust policy",
                          value: (
                            <Link
                              to="/$org/$project/settings/ci/$policyId"
                              params={{ org, project, policyId: run.trustPolicy.id }}
                              className="text-link hover:underline"
                            >
                              {run.trustPolicy.name}
                            </Link>
                          ),
                        },
                      ]
                    : []),
                  ...(run.baseline
                    ? [
                        {
                          label: "Compared with",
                          value: (
                            <Link
                              to="/$org/$project/suites/$suiteId/runs/$runId"
                              params={{ org, project, suiteId, runId: run.baseline.id }}
                              className="text-link hover:underline"
                            >
                              {suiteRunName({ id: run.baseline.id, ci: run.baseline })}
                            </Link>
                          ),
                        },
                      ]
                    : []),
                  ...(run.rerunOf
                    ? [
                        {
                          label: run.onlyFailed ? "Reran the failures of" : "Reran",
                          value: (
                            <Link
                              to="/$org/$project/suites/$suiteId/runs/$runId"
                              params={{ org, project, suiteId, runId: run.rerunOf }}
                              className="text-link hover:underline"
                            >
                              {`Run ${run.rerunOf.slice(-8)}`}
                            </Link>
                          ),
                        },
                      ]
                    : []),
                  ...(run.prioritized
                    ? [
                        {
                          label: "Went first",
                          value: `${count(run.prioritized.tests)} ${run.prioritized.tests === 1 ? "test" : "tests"} that failed before`,
                        },
                      ]
                    : []),
                  { label: "Runs", value: `${MODE[run.mode]} with ferridriver ${run.mode}` },
                  ...(run.ci.repository ? [{ label: "Repository", value: run.ci.repository }] : []),
                  ...(run.ci.branch ? [{ label: "Branch", value: run.ci.branch }] : []),
                  ...(run.ci.commit
                    ? [
                        {
                          label: "Commit",
                          value: <span className="font-mono type-meta break-all">{run.ci.commit}</span>,
                        },
                      ]
                    : []),
                  ...(run.ci.buildId
                    ? [
                        {
                          label: "CI build",
                          value: run.ci.url ? (
                            <a href={run.ci.url} target="_blank" rel="noreferrer" className="text-link hover:underline">
                              {[run.ci.provider, run.ci.buildId].filter(Boolean).join(" ")}
                              {(run.ci.attempt ?? 1) > 1 ? `, attempt ${run.ci.attempt}` : ""}
                              <ArrowUpRight className="ml-0.5 inline size-3.5" />
                            </a>
                          ) : (
                            [run.ci.provider, run.ci.buildId].filter(Boolean).join(" ")
                          ),
                        },
                      ]
                    : []),
                  ...(run.createdBy ? [{ label: "Started by", value: run.createdBy }] : []),
                  ...(run.ci.trigger ? [{ label: "Trigger", value: TRIGGER[run.ci.trigger] ?? run.ci.trigger }] : []),
                  { label: "Created", value: <Timestamp iso={run.createdAt} absolute /> },
                  ...(run.finishedAt
                    ? [{ label: "Finished", value: <Timestamp iso={run.finishedAt} absolute /> }]
                    : []),
                  {
                    label: "Settings",
                    value: [
                      `${run.workers} ${run.workers === 1 ? "worker" : "workers"} per unit`,
                      run.retries != null && `${run.retries} ${run.retries === 1 ? "retry" : "retries"}`,
                      run.maxFailures != null && `stops after ${run.maxFailures} failures`,
                      run.browser,
                    ]
                      .filter(Boolean)
                      .join(", "),
                  },
                  ...(run.labels.length > 0 ? [{ label: "Labels", value: run.labels.join(", ") }] : []),
                  { label: "Source", value: <span className="break-all">{run.source}</span> },
                  { label: "Run ID", value: <span className="font-mono type-meta break-all">{run.id}</span> },
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
