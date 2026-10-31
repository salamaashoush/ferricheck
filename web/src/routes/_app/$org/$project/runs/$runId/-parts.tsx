import { Link } from "@tanstack/react-router";
import { CodeBlock } from "#/components/app/code-block";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { KeyValue } from "#/components/app/key-value";
import { Panel } from "#/components/app/page";
import { Insights, Tests, Timings, VitalsStrip } from "#/components/app/run-result";
import { AccessibilityAudit, PageQualityScores, auditScope } from "#/components/app/run/accessibility";
import { Recorded } from "#/components/app/run/browser";
import { PhaseLegend, artifactKind } from "#/components/app/run/common";
import {
  AssertionTable,
  Body,
  Exchange,
  Headers,
  HopChain,
  TlsDetails,
  contentTypeOf,
} from "#/components/app/run/http";
import { ApiSteps, DnsRecords, TcpConversation } from "#/components/app/run/kinds";
import type { Run, RunContext } from "#/components/app/run/types";
import { StatusBadge } from "#/components/app/status";
import { ms, when } from "#/lib/format";
import type { RunPage } from "./-shared";

/**
 * One kind of thing a run's evidence holds. A run's parts are in tab order:
 * the first is its Result (or Steps) tab, every other one a tab of its own,
 * so no panel stacks headed sections.
 */
export type Part =
  | "steps"
  | "screenshot"
  | "assertions"
  | "request"
  | "response"
  | "timing"
  | "connection"
  | "answer"
  | "certificate"
  | "requests"
  | "ping"
  | "pings"
  | "vitals"
  | "insights"
  | "audit"
  | "quality"
  | "tests"
  | "metrics";

export const PART_LABEL: Record<Part, string> = {
  steps: "Steps",
  screenshot: "Screenshot",
  assertions: "Assertions",
  request: "Request",
  response: "Response",
  timing: "Timing",
  connection: "Connection",
  answer: "Answer",
  certificate: "Certificate",
  requests: "Requests",
  ping: "Ping",
  pings: "Pings",
  vitals: "Vitals",
  insights: "Insights",
  audit: "Audit",
  quality: "Page quality",
  tests: "Tests",
  metrics: "Metrics",
};

/** Whether the run still holds an artifact of this kind; an expired one is listed, never shown. */
function shown(run: Run, kind: string): boolean {
  const now = Date.now();
  return run.artifacts.some((a) => artifactKind(a) === kind && (!a.expiresAt || new Date(a.expiresAt).getTime() > now));
}

/** The parts this run has, in tab order. */
export function runParts(run: Run, context: RunContext): Part[] {
  const d = run.detail;
  const has = (part: Part, present: unknown): Part[] => (present ? [part] : []);
  const asserted = has("assertions", (d.assertions?.length ?? 0) > 0);
  switch (run.checkKind) {
    case "browser":
      return [
        ...((d.steps?.length ?? 0) > 0 ? (["steps"] as Part[]) : has("screenshot", shown(run, "screenshot"))),
        ...has("metrics", (d.metrics?.length ?? 0) > 0 || (d.notes?.length ?? 0) > 0),
      ];
    case "http":
      return [
        ...asserted,
        ...(d.exchange ? (["request"] as Part[]) : has("response", d.response)),
        ...has("timing", d.exchange),
      ];
    case "tcp":
      return [...asserted, ...has("connection", d.tcp), ...has("timing", d.timings)];
    case "dns":
      return [...asserted, ...has("answer", d.dns)];
    case "ssl":
      return [...asserted, ...has("certificate", d.certificate)];
    case "multistep":
      return has("requests", (d.apiSteps?.length ?? 0) > 0);
    case "heartbeat":
      return [...has("ping", d.ping), ...has("pings", context.recent.length > 0)];
    case "performance":
      return [...has("vitals", d.webVitals), ...has("insights", (d.insights?.length ?? 0) > 0)];
    case "accessibility":
      return [
        ...has("audit", d.accessibility),
        ...has("quality", d.accessibility?.pageQuality),
        ...has("screenshot", shown(run, "screenshot")),
      ];
    default:
      return has("tests", (d.tests?.length ?? 0) > 0);
  }
}

/** One part's panel. `steps` is the Result tab's own, since it drives the URL. */
export function PartPanel({ part, page, org }: { part: Exclude<Part, "steps">; page: RunPage; org: string }) {
  const { run, context } = page;
  const d = run.detail;
  switch (part) {
    case "screenshot":
      return page.screenshot ? (
        <>
          <PanelToolbar description="The page when the run ended." />
          <img
            src={page.artifactUrl(page.screenshot.name)}
            alt="The page when the run ended"
            className="rounded-lg border"
          />
        </>
      ) : null;
    case "assertions":
      return (
        <>
          <PanelToolbar
            description={
              run.errorCause === "tunnel_offline"
                ? "Each assertion the check makes, against the tunnel's refusal: no agent carried the request, so the target never answered."
                : "Each assertion the check makes, against what the run observed."
            }
          />
          <AssertionTable assertions={d.assertions ?? []} />
        </>
      );
    case "request":
      return d.exchange ? (
        <>
          <PanelToolbar description="What the runner sent, beside what came back." />
          <Exchange exchange={d.exchange} response={d.response} assertions={d.assertions ?? []} />
        </>
      ) : null;
    case "response":
      return d.response ? (
        <>
          <PanelToolbar description={`The response, status ${d.response.status}.`} />
          <div className="flex flex-col gap-3">
            <Panel className="p-4">
              <Headers headers={d.response.headers} />
            </Panel>
            <Body body={d.response.bodyPreview} contentType={contentTypeOf(d.response.headers)} />
          </div>
        </>
      ) : null;
    case "timing":
      return d.exchange ? (
        <HopTiming run={run} context={context} />
      ) : d.timings ? (
        <>
          <PanelToolbar description="How long each phase of the connection took." />
          <Panel className="p-4">
            <Timings timings={d.timings} />
          </Panel>
        </>
      ) : null;
    case "connection":
      return d.tcp ? (
        <>
          <PanelToolbar description="What was sent on the connection, and what came back." />
          <TcpConversation exchange={d.tcp} />
        </>
      ) : null;
    case "answer":
      return d.dns ? (
        <>
          <PanelToolbar description="The records the resolver answered with." />
          <DnsRecords answer={d.dns} />
        </>
      ) : null;
    case "certificate":
      return d.certificate ? (
        <>
          <PanelToolbar description="The certificate the server presented." />
          <TlsDetails tls={d.certificate} now={page.now} />
        </>
      ) : null;
    case "requests":
      return (
        <>
          <PanelToolbar description="In order; the run stopped at the first that failed." />
          <ApiSteps steps={d.apiSteps ?? []} />
        </>
      );
    case "ping":
      return d.ping ? (
        <>
          <PanelToolbar description="The ping that settled this run." />
          <div className="flex flex-col gap-3">
            <Panel className="p-4">
              <KeyValue
                columns={2}
                items={[
                  { label: "Method", value: <span className="font-mono type-meta">{d.ping.method}</span> },
                  { label: "From", value: <span className="font-mono type-meta">{d.ping.address ?? "Unknown"}</span> },
                  { label: "Client", value: <span className="break-all">{d.ping.userAgent ?? "Not sent"}</span> },
                ]}
              />
            </Panel>
            {d.log && <CodeBlock code={d.log} wrap label="Copy body" />}
          </div>
        </>
      ) : null;
    case "pings":
      return (
        <>
          <PanelToolbar description="The last 10 pings and misses, newest first." />
          <Panel className="divide-y">
            {context.recent
              .slice(-10)
              .reverse()
              .map((entry) => (
                <Link
                  key={entry.id}
                  to="/$org/$project/runs/$runId"
                  params={{ org, project: run.projectSlug, runId: entry.id }}
                  className="flex h-11 items-center gap-3 px-4 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
                  aria-current={entry.id === run.id ? "page" : undefined}
                >
                  <StatusBadge status={entry.status} label={entry.status === "passed" ? "Ping" : "Missed"} />
                  <span className="min-w-0 flex-1 truncate text-muted-foreground">{entry.error ?? ""}</span>
                  <span className="type-meta text-faint tabular-nums">{when(entry.startedAt)}</span>
                </Link>
              ))}
          </Panel>
        </>
      );
    case "vitals":
      return d.webVitals ? (
        <>
          <PanelToolbar description="Measured from a Chromium performance trace of the page load." />
          <VitalsStrip vitals={d.webVitals} />
        </>
      ) : null;
    case "insights":
      return (
        <>
          <PanelToolbar description="What DevTools would flag about this load." />
          <Panel className="p-4">
            <Insights insights={d.insights ?? []} />
          </Panel>
        </>
      );
    case "audit":
      return d.accessibility ? (
        <>
          <PanelToolbar description={`${auditScope(d.accessibility)}.`} />
          <AccessibilityAudit audit={d.accessibility} diff={context.diff?.accessibility} />
        </>
      ) : null;
    case "quality":
      return d.accessibility?.pageQuality ? (
        <>
          <PanelToolbar description="Lighthouse's SEO and best-practices audits; a score is the share of the audits that applied and passed." />
          <PageQualityScores quality={d.accessibility.pageQuality} />
        </>
      ) : null;
    case "tests":
      return (
        <>
          <PanelToolbar description="Each test the run held, with its outcome." />
          <Tests tests={d.tests ?? []} />
        </>
      );
    case "metrics":
      return (
        <>
          <PanelToolbar description="What the script recorded with check.metric() and check.note()." />
          <Recorded metrics={d.metrics ?? []} notes={d.notes ?? []} />
        </>
      );
  }
}

function HopTiming({ run, context }: { run: Run; context: RunContext }) {
  const exchange = run.detail.exchange!;
  const reference = context.lastPass ? [{ label: "Last pass", ms: context.lastPass.durationMs }] : [];
  const hops = exchange.hops.length;
  return (
    <>
      <PanelToolbar
        description={[
          hops === 1 ? "One request" : `${hops} requests`,
          hops > 1 && `${hops - 1} redirect${hops > 2 ? "s" : ""}`,
          context.lastPass && `The dashed line is the last pass (${ms(context.lastPass.durationMs)})`,
        ]
          .filter(Boolean)
          .join(". ")
          .concat(".")}
      />
      <div className="flex flex-col gap-2">
        <HopChain hops={exchange.hops} reference={reference} />
        <PhaseLegend />
      </div>
    </>
  );
}
