import { Link, Outlet, createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight, ArrowUpRight } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, suiteRunQuery } from "#/api/queries";
import type { SuiteRun } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { ConfirmDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { SuiteDuration, SuiteProgress, suiteRunName } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { useAction } from "#/hooks/use-action";
import { count } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/suites/$runId/_detail")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(projectsQuery(params.org)),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SuiteRunDetail,
});

const MODE: Record<string, string> = { test: "Specs", bdd: "Features" };

function verdictAlert(run: SuiteRun) {
  const { failed, flaky } = run.counts;
  switch (run.status) {
    case "failed":
      return (
        <InlineAlert
          tone="bad"
          title={failed > 0 ? `${count(failed)} ${failed === 1 ? "test" : "tests"} failed` : "Failed"}
        >
          {run.reason}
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
        <InlineAlert tone="neutral" title="Cancelled">
          {run.reason}
        </InlineAlert>
      );
    case "passed":
      return flaky > 0 ? (
        <InlineAlert tone="warn" title={`Passed, with ${count(flaky)} flaky ${flaky === 1 ? "test" : "tests"}`}>
          They failed first and passed on a retry.
        </InlineAlert>
      ) : null;
    default:
      return run.reason ? <InlineAlert tone="info" title={run.reason} /> : null;
  }
}

/** Where the run's screenshots stand, with the way to their review. */
function ScreenshotsAlert({ org, runId, visual }: { org: string; runId: string; visual: Schemas["VisualSummary"] }) {
  const { project } = Route.useParams();
  const outstanding = visual.unreviewed + visual.missing;
  const link = (
    <Link
      to="/$org/$project/suites/$runId/visual"
      params={{ org, project, runId }}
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
  const { org, project, runId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const running = run.status === "running";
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

  return (
    <Page size="wide">
      <PageHeader
        lead={<StatusDot status={run.status} className="size-2.5" />}
        title={suiteRunName(run)}
        badge={<StatusBadge status={run.status} />}
        meta={[
          run.ci.commit && <span className="font-mono type-meta">{run.ci.commit.slice(0, 7)}</span>,
          MODE[run.mode],
          <span key="when">
            Started <Timestamp iso={run.createdAt} />
          </span>,
          <SuiteDuration key="duration" run={run} />,
        ]}
        actions={
          running &&
          projects.some((p) => p.id === run.projectId && p.can.includes("suites.run")) && (
            <ConfirmDialog
              title="Cancel this suite run?"
              description="No more tests are handed out, and the workers running some stop at once. The run ends without a verdict."
              action="Cancel run"
              onConfirm={() => cancel.mutate(undefined)}
            >
              <Button variant="outline" disabled={cancel.isPending}>
                Cancel run
              </Button>
            </ConfirmDialog>
          )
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
                  {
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
                to: "/$org/$project/suites/$runId",
                params: { org, project, runId },
                count: run.counts.total,
              },
              {
                label: "Units",
                to: "/$org/$project/suites/$runId/units",
                params: { org, project, runId },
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
                  ...(run.environment ? [{ label: "Environment", value: run.environment }] : []),
                  { label: "Pool", value: run.location },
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
