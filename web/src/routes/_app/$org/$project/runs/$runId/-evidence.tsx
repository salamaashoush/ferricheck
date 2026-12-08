import { useCallback, useMemo, useState } from "react";
import { ArrowUpRight } from "lucide-react";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { Panel } from "#/components/app/page";
import { FramePlayer, NetworkWaterfall, StepList, requestFailed, stepAt } from "#/components/app/run/browser";
import type { NetworkFilter } from "#/components/app/run/browser";
import { PhaseLegend, size as formatSize } from "#/components/app/run/common";
import type { Frame, NetworkEntry, NetworkLog, Run, Step } from "#/components/app/run/types";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";

export function BrowserEvidence({
  run,
  network,
  script,
  frameUrl,
  screenshot,
  selected,
  atMs,
  onNavigate,
}: {
  run: Run;
  network: NetworkLog | null | undefined;
  script: string | undefined;
  frameUrl: (frame: Frame) => string;
  screenshot: string | undefined;
  selected: string | undefined;
  atMs: number | undefined;
  onNavigate: (step: string | undefined, t: number | undefined) => void;
}) {
  const steps = useMemo(() => run.detail.steps ?? [], [run.detail.steps]);
  const frames = network?.frames ?? [];
  const failing = steps.find((s) => s.status !== "passed");
  const open = selected ?? (selected === undefined ? failing?.id : undefined);
  const at = atMs ?? (failing ? failing.startMs + failing.durationMs : 0);
  const onSelect = useCallback(
    (step: Step) => onNavigate(step.id === open ? "" : step.id, step.startMs + step.durationMs),
    [onNavigate, open],
  );
  const onSeek = useCallback((value: number) => onNavigate(stepAt(steps, value)?.id, value), [onNavigate, steps]);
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

const TRACE_AUTO_OPEN_MAX_BYTES = 5 * 1024 * 1024;

export function TraceSection({ url, size }: { url: string; size: number }) {
  const [open, setOpen] = useState(size <= TRACE_AUTO_OPEN_MAX_BYTES);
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
            The trace is {formatSize(size)} (larger than 5 MB) and loads in the viewer when you open it.
          </span>
          <Button variant="outline" size="sm" className="ml-auto" onClick={() => setOpen(true)}>
            Open trace viewer
          </Button>
        </Panel>
      )}
    </>
  );
}
