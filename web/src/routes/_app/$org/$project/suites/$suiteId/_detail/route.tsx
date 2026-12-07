import { Link, Outlet, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight } from "lucide-react";
import { suiteQuery, suiteTrendsQuery } from "#/api/queries";
import type { Suite } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { SuiteTrendsStrip, suiteStatus, suiteStatusLabel } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { count, ms, percent } from "#/lib/format";
import { suiteRunName } from "#/lib/suites";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/_detail")({
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SuiteDetail,
});

/** The one thing about the suite that needs a person, or nothing. */
function Condition({ org, project, suite }: { org: string; project: string; suite: Suite }) {
  const branch = suite.defaultBranch ?? "every branch";
  const since = suite.failingSince;
  if (since) {
    return (
      <InlineAlert
        tone="bad"
        title={`${branch} is failing since ${suiteRunName({ id: since.id, ci: { commit: since.commit, message: since.message } })}`}
        action={
          <Link
            to="/$org/$project/suites/$suiteId/runs/$runId"
            params={{ org, project, suiteId: suite.id, runId: since.id }}
            className="inline-flex items-center gap-1 font-medium text-link"
          >
            Open run <ArrowRight className="size-3.5" />
          </Link>
        }
      >
        It has failed every run since <Timestamp iso={since.createdAt} />.
      </InlineAlert>
    );
  }
  if (suite.flakyTests > 0) {
    return (
      <InlineAlert
        tone="warn"
        title={`${count(suite.flakyTests)} ${suite.flakyTests === 1 ? "test was" : "tests were"} flaky on ${branch} in 30 days`}
        action={
          <Link
            to="/$org/$project/suites/$suiteId/tests"
            params={{ org, project, suiteId: suite.id }}
            className="inline-flex items-center gap-1 font-medium text-link"
          >
            See which <ArrowRight className="size-3.5" />
          </Link>
        }
      >
        Each failed, then passed on a retry, or changed between passing and failing.
      </InlineAlert>
    );
  }
  if (suite.mutedTests > 0) {
    return (
      <InlineAlert
        tone="neutral"
        title={`${count(suite.mutedTests)} ${suite.mutedTests === 1 ? "test is" : "tests are"} muted`}
      >
        Muted tests run and record their attempts, and fail no run.
      </InlineAlert>
    );
  }
  return null;
}

function SuiteDetail() {
  const { org, project, suiteId } = Route.useParams();
  const { data: suite } = useSuspenseQuery(suiteQuery(org, project, suiteId));
  const trends = useQuery(suiteTrendsQuery(org, project, suiteId, 30, suite.defaultBranch ?? undefined));
  const status = suiteStatus(suite);
  const on = suite.defaultBranch ? `on ${suite.defaultBranch}` : "on every branch";
  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={status} className="size-2.5" />}
        title={suite.name}
        badge={<StatusBadge status={status} label={suiteStatusLabel(status)} />}
        meta={[
          suite.name !== suite.source && (
            <span key="source" className="font-mono type-meta">
              {suite.source}
            </span>
          ),
          suite.defaultBranch && <span key="branch">Default branch {suite.defaultBranch}</span>,
          suite.lastRunAt && (
            <span key="last">
              Last run <Timestamp iso={suite.lastRunAt} />
            </span>
          ),
          suite.running > 0 && <span key="running">{`${count(suite.running)} running now`}</span>,
        ]}
      />
      <Section id="summary">
        <div className="flex flex-col gap-3">
          <Condition org={org} project={project} suite={suite} />
          <StatStrip
            items={[
              {
                label: "Pass rate",
                value: suite.passRate == null ? "—" : percent(suite.passRate * 100),
                tone: suite.passRate != null && suite.passRate < 1 ? "bad" : undefined,
                sub: `${on}, 30 days`,
              },
              {
                label: "Flaky tests",
                value: count(suite.flakyTests),
                tone: suite.flakyTests > 0 ? "warn" : undefined,
                sub: `${on}, 30 days`,
              },
              { label: "Median duration", value: ms(suite.medianMs), sub: `${on}, 30 days` },
              { label: "Runs", value: count(suite.runs), sub: `${on}, 30 days` },
            ]}
          />
          {trends.data && trends.data.items.length > 0 && <SuiteTrendsStrip points={trends.data.items} />}
        </div>
      </Section>
      <DetailTabs
        label="Suite"
        tabs={[
          { label: "Runs", to: "/$org/$project/suites/$suiteId", params: { org, project, suiteId } },
          { label: "Tests", to: "/$org/$project/suites/$suiteId/tests", params: { org, project, suiteId } },
          { label: "Settings", to: "/$org/$project/suites/$suiteId/settings", params: { org, project, suiteId } },
        ]}
      >
        <Outlet />
      </DetailTabs>
    </Page>
  );
}
