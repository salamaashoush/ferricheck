import { useQuery } from "@tanstack/react-query";
import { ArrowUpRight, Plus } from "lucide-react";
import { useCallback, useMemo, useState } from "react";
import { jobNetworkQuery } from "#/api/queries";
import type { Job } from "#/api/queries";
import type { Assertion } from "#/components/app/check-form/values";
import { Disclosure } from "#/components/app/disclosure";
import { Panel } from "#/components/app/page";
import { FailureText, Insights, Tests, Timings } from "#/components/app/run-result";
import { ConsoleList, FramePlayer, NetworkWaterfall, Recorded, StepList, stepAt } from "#/components/app/run/browser";
import { Verdict } from "#/components/app/run/common";
import { AssertionTable, Body, Exchange, Headers, TlsDetails, contentTypeOf } from "#/components/app/run/http";
import { AccessibilityEvidence } from "#/components/app/run/accessibility";
import { AuditRunPanel } from "#/components/app/run/audit";
import { HeapRunPanel } from "#/components/app/run/heap";
import { ApiSteps, DnsRecords, TcpConversation } from "#/components/app/run/kinds";
import { LlmRunPanel } from "#/components/app/run/llm";
import { McpRunPanel } from "#/components/app/run/mcp";
import { PerformanceDiagnostics } from "#/components/app/run/performance";
import { VideoPlayer } from "#/components/app/run/video-player";
import { WebmcpRunPanel } from "#/components/app/run/webmcp";
import type { Frame, Step } from "#/components/app/run/types";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { ms } from "#/lib/format";
import { artifactKind } from "#/lib/runs";

type Report = NonNullable<Job["result"]>;
/** A report with the parts the API may omit when empty filled in. */
type Full = Report & { detail: NonNullable<Report["detail"]>; artifacts: NonNullable<Report["artifacts"]> };

/** A few assertions the response would satisfy, for a person to adopt with one click. */
function suggestions(report: Full, existing: Assertion[]): { label: string; assertion: Assertion }[] {
  const response = report.detail.response;
  if (!response) return [];
  const found: { label: string; assertion: Assertion }[] = [
    {
      label: `Status is ${response.status}`,
      assertion: { source: "status_code", comparison: "equals", target: String(response.status) },
    },
  ];
  const budget = Math.max(500, Math.ceil((report.durationMs * 2) / 100) * 100);
  found.push({
    label: `Responds within ${budget} ms`,
    assertion: { source: "response_time", comparison: "less_than", target: String(budget) },
  });
  const type = contentTypeOf(response.headers);
  if (type) {
    const essence = (type.split(";")[0] ?? "").trim();
    found.push({
      label: `Content-Type contains ${essence}`,
      assertion: { source: "header", property: "content-type", comparison: "contains", target: essence },
    });
  }
  try {
    const body: unknown = JSON.parse(response.bodyPreview);
    if (body && typeof body === "object" && !Array.isArray(body)) {
      for (const [key, value] of Object.entries(body).slice(0, 8)) {
        if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) continue;
        if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
          found.push({
            label: `$.${key} equals ${JSON.stringify(value)}`,
            assertion: { source: "json_body", property: `$.${key}`, comparison: "equals", target: String(value) },
          });
        }
      }
    }
  } catch {
    // Not JSON, or a truncated preview: nothing to suggest from the body.
  }
  const same = (a: Assertion, b: Assertion) =>
    a.source === b.source &&
    (a.property ?? "") === (b.property ?? "") &&
    a.comparison === b.comparison &&
    a.target === b.target;
  return found.filter((s) => !existing.some((e) => same(e, s.assertion))).slice(0, 6);
}

function HttpResult({
  report,
  assertions,
  onAddAssertion,
}: {
  report: Full;
  assertions: Assertion[];
  onAddAssertion?: (assertion: Assertion) => void;
}) {
  const detail = report.detail;
  const offered = onAddAssertion ? suggestions(report, assertions) : [];
  return (
    <div className="flex flex-col gap-4">
      {report.error && <FailureText>{report.error}</FailureText>}
      {detail.assertions && detail.assertions.length > 0 && <AssertionTable assertions={detail.assertions} />}
      {offered.length > 0 && (
        <div className="flex flex-col gap-1.5">
          <h3 className="type-label text-faint">Add an assertion</h3>
          <div className="flex flex-wrap gap-1.5">
            {offered.map((s) => (
              <Button
                key={s.label}
                type="button"
                variant="outline"
                size="sm"
                className="max-w-full font-mono text-xs"
                onClick={() => onAddAssertion?.(s.assertion)}
              >
                <Plus /> <span className="truncate">{s.label}</span>
              </Button>
            ))}
          </div>
        </div>
      )}
      {detail.exchange ? (
        <Exchange exchange={detail.exchange} response={detail.response} assertions={detail.assertions ?? []} />
      ) : (
        detail.response && (
          <div className="flex flex-col gap-2">
            <p className="font-mono type-meta font-medium">{detail.response.status}</p>
            <Body body={detail.response.bodyPreview} contentType={contentTypeOf(detail.response.headers)} />
            <Disclosure label={`${detail.response.headers.length} headers`}>
              <Headers headers={detail.response.headers} />
            </Disclosure>
          </div>
        )
      )}
      {detail.timings && (
        <Panel className="p-4">
          <Timings timings={detail.timings} />
        </Panel>
      )}
    </div>
  );
}

function BrowserResult({
  org,
  project,
  job,
  report,
  script,
}: {
  org: string;
  project: string;
  job: string;
  report: Full;
  script: string;
}) {
  const hasLog = report.artifacts.some((a) => a.name === "detail.json.gz");
  const { data: network } = useQuery({ ...jobNetworkQuery(org, project, job), enabled: hasLog });
  const steps = useMemo(() => report.detail.steps ?? [], [report.detail.steps]);
  const frames = network?.frames ?? [];
  const failing = steps.find((s) => s.status !== "passed");
  const [open, setOpen] = useState<string | undefined>(failing?.id);
  const [at, setAt] = useState(failing ? failing.startMs + failing.durationMs : 0);
  const artifactUrl = (name: string) => `/api/v1/orgs/${org}/projects/${project}/jobs/${job}/artifacts/${name}`;
  const frameUrl = (frame: Frame) => `${artifactUrl(frame.trace)}/entries/${encodeURIComponent(frame.entry)}`;
  const trace = report.artifacts.find((a) => artifactKind(a) === "trace");
  const video = report.artifacts.find((a) => artifactKind(a) === "video");
  const screenshot = report.artifacts.find((a) => artifactKind(a) === "screenshot");
  const onSelect = useCallback(
    (step: Step) => {
      setOpen(step.id === open ? undefined : step.id);
      setAt(step.startMs + step.durationMs);
    },
    [open],
  );
  const onSeek = useCallback(
    (value: number) => {
      setAt(value);
      setOpen(stepAt(steps, value)?.id);
    },
    [steps],
  );
  const failed = report.status === "failed" || report.status === "error";
  const summary = report.detail.verdict?.summary ?? report.error;
  const entries = network?.entries ?? [];
  const consoleEntries = network?.console ?? report.detail.console ?? [];
  return (
    <div className="flex flex-col gap-4">
      {failed && summary && <Verdict tone="bad" title={summary} />}
      {steps.length > 0 ? (
        <>
          {frames.length > 0 ? (
            <FramePlayer steps={steps} frames={frames} frameUrl={frameUrl} atMs={at} onSeek={onSeek} />
          ) : (
            screenshot && (
              <img
                src={artifactUrl(screenshot.name)}
                alt="The page when the test ended"
                className="rounded-lg border"
              />
            )
          )}
          <StepList
            steps={steps}
            network={entries}
            script={script}
            selected={open}
            onSelect={onSelect}
            frameUrl={frameUrl}
          />
          {((report.detail.metrics?.length ?? 0) > 0 || (report.detail.notes?.length ?? 0) > 0) && (
            <Recorded metrics={report.detail.metrics ?? []} notes={report.detail.notes ?? []} />
          )}
        </>
      ) : (
        <>
          {!summary && report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.tests && report.detail.tests.length > 0 && <Tests tests={report.detail.tests} />}
        </>
      )}
      {(consoleEntries.length > 0 || (report.detail.pageErrors?.length ?? 0) > 0) && (
        <Disclosure label={`Console, ${consoleEntries.length} ${consoleEntries.length === 1 ? "line" : "lines"}`}>
          <ConsoleList console={consoleEntries} pageErrors={report.detail.pageErrors ?? []} />
        </Disclosure>
      )}
      {entries.length > 0 && (
        <Disclosure label={`Network, ${entries.length} ${entries.length === 1 ? "request" : "requests"}`}>
          <NetworkWaterfall entries={entries} filter="all" />
        </Disclosure>
      )}
      {video && (
        <VideoPlayer
          src={artifactUrl(video.name)}
          name={video.name}
          bytes={video.size}
          label="the recording of this test"
        />
      )}
      {trace && (
        <Button variant="outline" size="sm" className="w-fit" asChild>
          <a
            href={`/trace/index.html?trace=${encodeURIComponent(artifactUrl(trace.name))}`}
            target="_blank"
            rel="noreferrer"
          >
            Open the trace <ArrowUpRight />
          </a>
        </Button>
      )}
    </div>
  );
}

/** Everything a test of an unsaved definition recorded, in the shape its run page will show. */
export function TrialResult({
  org,
  project,
  job,
  report: given,
  kind,
  script,
  assertions,
  steps,
  onAddAssertion,
}: {
  org: string;
  project: string;
  job: string;
  report: Report;
  /** Multistep: how many requests the definition has, to say how many never ran. */
  steps?: number;
  kind: CheckKind;
  script: string;
  assertions: Assertion[];
  onAddAssertion?: (assertion: Assertion) => void;
}) {
  const report: Full = { ...given, detail: given.detail ?? {}, artifacts: given.artifacts ?? [] };
  const vitals = report.detail.webVitals;
  const insights = report.detail.insights ?? [];
  switch (kind) {
    case "browser":
      return <BrowserResult org={org} project={project} job={job} report={report} script={script} />;
    case "http":
      return <HttpResult report={report} assertions={assertions} onAddAssertion={onAddAssertion} />;
    case "multistep":
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {(report.detail.apiSteps ?? []).length > 0 && (
            <ApiSteps steps={report.detail.apiSteps ?? []} planned={steps} />
          )}
        </div>
      );
    case "accessibility": {
      const artifactUrl = (name: string) => `/api/v1/orgs/${org}/projects/${project}/jobs/${job}/artifacts/${name}`;
      const screenshot = report.artifacts.find((a) => artifactKind(a) === "screenshot");
      const trace = report.artifacts.find((a) => artifactKind(a) === "trace");
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.accessibility && (
            <AccessibilityEvidence
              audit={report.detail.accessibility}
              screenshot={screenshot && artifactUrl(screenshot.name)}
            />
          )}
          {trace && (
            <Button variant="outline" size="sm" className="w-fit" asChild>
              <a
                href={`/trace/index.html?trace=${encodeURIComponent(artifactUrl(trace.name))}`}
                target="_blank"
                rel="noreferrer"
              >
                Open the trace <ArrowUpRight />
              </a>
            </Button>
          )}
        </div>
      );
    }
    case "audit": {
      const artifactUrl = (name: string) => `/api/v1/orgs/${org}/projects/${project}/jobs/${job}/artifacts/${name}`;
      const reportArtifacts = report.artifacts
        .filter((a) => a.name.startsWith("audit-report"))
        .map((a) => ({ name: a.name, href: artifactUrl(a.name), size: a.size }));
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.audit && <AuditRunPanel audit={report.detail.audit} artifacts={reportArtifacts} />}
        </div>
      );
    }
    case "heap": {
      const artifactUrl = (name: string) => `/api/v1/orgs/${org}/projects/${project}/jobs/${job}/artifacts/${name}`;
      const reportArtifacts = report.artifacts
        .filter((a) => a.name.startsWith("heap-report"))
        .map((a) => ({ name: a.name, href: artifactUrl(a.name), size: a.size }));
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.heap && <HeapRunPanel heap={report.detail.heap} artifacts={reportArtifacts} />}
        </div>
      );
    }
    case "mcp":
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.mcp && <McpRunPanel mcp={report.detail.mcp} />}
        </div>
      );
    case "llm":
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.llm && <LlmRunPanel llm={report.detail.llm} assertions={report.detail.assertions ?? []} />}
        </div>
      );
    case "webmcp":
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.webmcp && <WebmcpRunPanel webmcp={report.detail.webmcp} />}
        </div>
      );
    case "dns":
    case "ssl":
    case "tcp":
      return (
        <div className="flex flex-col gap-3">
          {report.error && <FailureText>{report.error}</FailureText>}
          {(report.detail.assertions ?? []).length > 0 && (
            <AssertionTable assertions={report.detail.assertions ?? []} />
          )}
          {report.detail.dns && <DnsRecords answer={report.detail.dns} />}
          {report.detail.certificate && <TlsDetails tls={report.detail.certificate} now={Date.now()} />}
          {report.detail.tcp && <TcpConversation exchange={report.detail.tcp} />}
          {kind === "tcp" && report.detail.timings && (
            <Panel className="p-4">
              <Timings timings={report.detail.timings} />
            </Panel>
          )}
        </div>
      );
    default:
      return (
        <div className="flex flex-col gap-4">
          {report.error && <FailureText>{report.error}</FailureText>}
          {report.detail.timings && (
            <Panel className="p-4">
              <Timings timings={report.detail.timings} />
            </Panel>
          )}
          {vitals && <PerformanceDiagnostics vitals={vitals} />}
          {insights.length > 0 && (
            <Panel className="p-4">
              <Insights insights={insights} />
            </Panel>
          )}
          {report.durationMs > 0 && !report.error && (
            <p className="text-muted-foreground">Finished in {ms(report.durationMs)}.</p>
          )}
        </div>
      );
  }
}
