import { Link } from "@tanstack/react-router";
import { useCallback, useMemo, useState } from "react";
import { ArrowUpRight } from "lucide-react";
import { CodeBlock } from "#/components/app/code-block";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { KeyValue } from "#/components/app/key-value";
import { Panel, Section } from "#/components/app/page";
import { Insights, Tests, Timings, VitalsStrip } from "#/components/app/run-result";
import { FramePlayer, NetworkWaterfall, StepList, requestFailed, stepAt } from "#/components/app/run/browser";
import type { NetworkFilter } from "#/components/app/run/browser";
import { PhaseLegend } from "#/components/app/run/common";
import { AssertionTable, Body, Exchange, Headers, HopChain, contentTypeOf } from "#/components/app/run/http";
import type { Frame, NetworkEntry, NetworkLog, Run, RunContext, Step } from "#/components/app/run/types";
import { StatusBadge } from "#/components/app/status";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { ms, when } from "#/lib/format";

export function BrowserEvidence({
  run,
  network,
  script,
  frameUrl,
  screenshot,
  selected,
  atMs,
  onNavigate,
  recordedTests,
}: {
  run: Run;
  network: NetworkLog | null | undefined;
  script: string | undefined;
  frameUrl: (frame: Frame) => string;
  screenshot: string | undefined;
  selected: string | undefined;
  atMs: number | undefined;
  onNavigate: (step: string | undefined, t: number | undefined) => void;
  /** The run's tests are listed with their attempts below. */
  recordedTests: boolean;
}) {
  const steps = run.detail.steps ?? [];
  const frames = network?.frames ?? [];
  const failing = steps.find((s) => s.status !== "passed");
  const open = selected ?? (selected === undefined ? failing?.id : undefined);
  const at = atMs ?? (failing ? failing.startMs + failing.durationMs : 0);
  const onSelect = useCallback(
    (step: Step) => onNavigate(step.id === open ? "" : step.id, step.startMs + step.durationMs),
    [onNavigate, open],
  );
  const onSeek = useCallback((value: number) => onNavigate(stepAt(steps, value)?.id, value), [onNavigate, steps]);
  if (steps.length === 0) {
    return (
      <>
        {screenshot && (
          <Section id="screenshot" title="Screenshot">
            <img src={screenshot} alt="The page when the run ended" className="rounded-lg border" />
          </Section>
        )}
        {!recordedTests && run.detail.tests && run.detail.tests.length > 0 && (
          <Section id="tests" title="Tests">
            <Tests tests={run.detail.tests} />
          </Section>
        )}
      </>
    );
  }
  return (
    <>
      {frames.length > 0 && <PanelToolbar description="Select a step, or drag along the ruler, to see the page." />}
      <div className="flex flex-col gap-3">
        {frames.length > 0 ? (
          <FramePlayer steps={steps} frames={frames} frameUrl={frameUrl} atMs={at} onSeek={onSeek} />
        ) : (
          screenshot && <img src={screenshot} alt="The page when the run ended" className="rounded-lg border" />
        )}
        <StepList
          steps={steps}
          network={network?.entries}
          script={script}
          selected={open || undefined}
          onSelect={onSelect}
          frameUrl={frameUrl}
        />
      </div>
    </>
  );
}

export function NetworkSection({
  entries,
  stepId,
  browser,
}: {
  entries: NetworkEntry[];
  stepId: string | undefined;
  browser: boolean;
}) {
  const [filter, setFilter] = useState<NetworkFilter>("all");
  const failures = useMemo(() => entries.filter(requestFailed).length, [entries]);
  return (
    <>
      <PanelToolbar
        description={`${entries.length} ${entries.length === 1 ? "request" : "requests"}, ${failures} failed.`}
      >
        <SegmentedControl
          label="Requests to show"
          size="sm"
          value={filter}
          onChange={setFilter}
          items={[
            { value: "all", label: "All", count: entries.length },
            { value: "failed", label: "Failed", count: failures },
            ...(browser ? [{ value: "step" as const, label: "Selected step" }] : []),
          ]}
        />
      </PanelToolbar>
      <div className="flex flex-col gap-2">
        <NetworkWaterfall entries={entries} filter={filter} stepId={stepId} />
        <PhaseLegend />
      </div>
    </>
  );
}

/** What an HTTP run's Result tab holds: its assertions, or the exchange itself when it made none. */
export function HttpResult({ run }: { run: Run }) {
  const detail = run.detail;
  const assertions = detail.assertions ?? [];
  if (assertions.length > 0) {
    return (
      <>
        <PanelToolbar description="Each assertion the check makes, against what the response held." />
        <AssertionTable assertions={assertions} />
      </>
    );
  }
  if (detail.exchange) return <HttpRequest run={run} />;
  if (!detail.response) return null;
  return (
    <>
      <PanelToolbar description={`The response, status ${detail.response.status}.`} />
      <div className="flex flex-col gap-3">
        {detail.timings && (
          <Panel className="p-4">
            <Timings timings={detail.timings} />
          </Panel>
        )}
        <Panel className="p-4">
          <Headers headers={detail.response.headers} />
        </Panel>
        <Body body={detail.response.bodyPreview} contentType={contentTypeOf(detail.response.headers)} />
      </div>
    </>
  );
}

/** Whether an HTTP run has a Request tab of its own: an exchange, and assertions holding the Result tab. */
export const hasRequestTab = (run: Run) =>
  run.checkKind === "http" && Boolean(run.detail.exchange) && (run.detail.assertions?.length ?? 0) > 0;

export function HttpTiming({ run, context }: { run: Run; context: RunContext }) {
  const exchange = run.detail.exchange;
  if (!exchange) return null;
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

export function HttpRequest({ run }: { run: Run }) {
  const detail = run.detail;
  if (!detail.exchange) return null;
  return (
    <>
      <PanelToolbar description="What the runner sent, beside what came back." />
      <Exchange exchange={detail.exchange} response={detail.response} assertions={detail.assertions ?? []} />
    </>
  );
}

export function HeartbeatEvidence({ org, run, context }: { org: string; run: Run; context: RunContext }) {
  const ping = run.detail.ping;
  return (
    <>
      {ping && (
        <Section id="ping" title="Ping">
          <Panel className="p-4">
            <KeyValue
              columns={2}
              items={[
                { label: "Method", value: <span className="font-mono type-meta">{ping.method}</span> },
                { label: "From", value: <span className="font-mono type-meta">{ping.address ?? "Unknown"}</span> },
                { label: "Client", value: <span className="break-all">{ping.userAgent ?? "Not sent"}</span> },
              ]}
            />
          </Panel>
          {run.detail.log && <CodeBlock className="mt-3" code={run.detail.log} wrap label="Copy body" />}
        </Section>
      )}
      <Section id="pings" title="Recent pings and misses" description="The last 10, newest first.">
        <Panel className="divide-y">
          {context.recent
            .slice(-10)
            .reverse()
            .map((entry) => (
              <Link
                key={entry.id}
                to="/$org/runs/$runId"
                params={{ org, runId: entry.id }}
                className="flex items-center gap-3 px-4 py-2 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
                aria-current={entry.id === run.id ? "page" : undefined}
              >
                <StatusBadge status={entry.status} label={entry.status === "passed" ? "Ping" : "Missed"} />
                <span className="min-w-0 flex-1 truncate text-muted-foreground">{entry.error ?? ""}</span>
                <span className="type-meta text-faint tabular-nums">{when(entry.startedAt)}</span>
              </Link>
            ))}
        </Panel>
      </Section>
    </>
  );
}

export function PerformanceEvidence({ run }: { run: Run }) {
  const detail = run.detail;
  return (
    <>
      {detail.webVitals && (
        <Section
          id="vitals"
          title="Web Vitals"
          description="Measured from a Chromium performance trace of the page load."
        >
          <VitalsStrip vitals={detail.webVitals} />
        </Section>
      )}
      {detail.insights && detail.insights.length > 0 && (
        <Section id="insights" title="Insights" description="What DevTools would flag about this load.">
          <Panel className="p-4">
            <Insights insights={detail.insights} />
          </Panel>
        </Section>
      )}
    </>
  );
}

export function TraceSection({ url, size }: { url: string; size: number }) {
  const [open, setOpen] = useState(false);
  const src = `/trace/index.html?trace=${encodeURIComponent(url)}`;
  return (
    <>
      <PanelToolbar description="Every action with its DOM snapshots, in the Playwright trace viewer.">
        <Button variant="outline" size="sm" asChild>
          <a href={src} target="_blank" rel="noreferrer">
            Open in new tab <ArrowUpRight />
          </a>
        </Button>
      </PanelToolbar>
      {open ? (
        <iframe title="Trace viewer" src={src} className="h-[640px] w-full rounded-lg border bg-card" />
      ) : (
        <Panel className="flex flex-wrap items-center gap-3 px-4 py-3">
          <span className="text-muted-foreground">
            The trace is {Math.round(size / 1024)} KB and loads in the viewer when you open it.
          </span>
          <Button variant="outline" size="sm" className="ml-auto" onClick={() => setOpen(true)}>
            Open trace viewer
          </Button>
        </Panel>
      )}
    </>
  );
}
