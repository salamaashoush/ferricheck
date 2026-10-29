import { createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { FileQuestion } from "lucide-react";
import { z } from "zod";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { Panel, Section } from "#/components/app/page";
import { Timings } from "#/components/app/run-result";
import { AccessibilityEvidence } from "#/components/app/run/accessibility";
import { AssertionTable, TlsDetails } from "#/components/app/run/http";
import { Recorded } from "#/components/app/run/browser";
import { ApiSteps, DnsRecords, TcpConversation } from "#/components/app/run/kinds";
import { Tests } from "#/components/app/run-result";
import { BrowserEvidence, HeartbeatEvidence, HttpEvidence, PerformanceEvidence } from "./-evidence";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/runs/$runId/")({
  validateSearch: z.object({ test: z.string().optional() }),
  // A test's sheet opened from the run page itself before tests had a tab of their own.
  beforeLoad: ({ params, search }) => {
    if (search.test) throw redirect({ to: "/$org/runs/$runId/tests", params, search: { test: search.test } });
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ResultTab,
});

function ResultTab() {
  const { org, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const page = useRunPage(org, runId);
  const { run, context } = page;
  const detail = run.detail;
  const assertions = detail.assertions && detail.assertions.length > 0 && (
    <Section id="assertions" title="Assertions">
      <AssertionTable assertions={detail.assertions} />
    </Section>
  );
  const content = (() => {
    switch (run.checkKind) {
      case "browser":
        return (
          <>
            <BrowserEvidence
              run={run}
              network={page.network}
              script={page.script}
              frameUrl={page.frameUrl}
              screenshot={page.screenshot && page.artifactUrl(page.screenshot.name)}
              selected={search.step}
              atMs={search.t}
              onNavigate={(step, t) =>
                void navigate({ search: (prev) => ({ ...prev, step, t }), replace: true, resetScroll: false })
              }
              recordedTests={(page.tests?.length ?? 0) > 0}
            />
            {((detail.metrics?.length ?? 0) > 0 || (detail.notes?.length ?? 0) > 0) && (
              <Section
                id="recorded"
                title="Recorded by the script"
                description="What check.metric() and check.note() recorded."
              >
                <Recorded metrics={detail.metrics ?? []} notes={detail.notes ?? []} />
              </Section>
            )}
          </>
        );
      case "http":
        return (
          <>
            {assertions}
            <HttpEvidence run={run} context={context} />
          </>
        );
      case "tcp":
        return (
          <>
            {detail.timings && (
              <Section id="timing" title="Timing">
                <Panel className="p-4">
                  <Timings timings={detail.timings} />
                </Panel>
              </Section>
            )}
            {detail.tcp && (
              <Section id="conversation" title="Connection">
                <TcpConversation exchange={detail.tcp} />
              </Section>
            )}
            {assertions}
          </>
        );
      case "dns":
        return (
          <>
            {assertions}
            {detail.dns && (
              <Section id="records" title="Answer">
                <DnsRecords answer={detail.dns} />
              </Section>
            )}
          </>
        );
      case "ssl":
        return (
          <>
            {assertions}
            {detail.certificate && (
              <Section id="certificate" title="Certificate">
                <TlsDetails tls={detail.certificate} now={page.now} />
              </Section>
            )}
          </>
        );
      case "multistep":
        return detail.apiSteps && detail.apiSteps.length > 0 ? (
          <Section id="requests" title="Requests" description="In order; the run stopped at the first that failed.">
            <ApiSteps steps={detail.apiSteps} />
          </Section>
        ) : null;
      case "heartbeat":
        return <HeartbeatEvidence org={org} run={run} context={context} />;
      case "performance":
        return <PerformanceEvidence run={run} />;
      case "accessibility":
        return detail.accessibility ? (
          <AccessibilityEvidence
            audit={detail.accessibility}
            diff={context.diff?.accessibility}
            screenshot={page.screenshot && page.artifactUrl(page.screenshot.name)}
          />
        ) : null;
      default:
        return detail.tests && detail.tests.length > 0 ? <Tests tests={detail.tests} /> : null;
    }
  })();
  return (
    content ?? (
      <Panel>
        <EmptyState
          icon={FileQuestion}
          title="Nothing recorded"
          description="The runner sent no evidence for this run beyond its verdict."
        />
      </Panel>
    )
  );
}
