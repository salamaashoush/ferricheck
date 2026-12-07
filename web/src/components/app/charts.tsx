import { useMemo, useState } from "react";
import {
  Area,
  AreaChart,
  Bar,
  BarChart,
  CartesianGrid,
  Line,
  LineChart,
  ReferenceArea,
  ReferenceLine,
  XAxis,
  YAxis,
} from "recharts";
import type { Schemas } from "#/api/client";
import { cn } from "cn";
import { ChangeEventMarkerStrip } from "#/components/app/charts/change-events-markers";
import { CHANGE_EVENT_KIND_STYLE, bucketChangeEvents } from "#/components/app/charts/change-events-overlay";
import { SegmentedControl } from "#/components/app/toolbar";
import { ChartContainer, ChartTooltip, ChartTooltipContent } from "#/components/ui/chart";
import type { ChartConfig } from "#/components/ui/chart";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { calendarDay, count, ms, percent, tick, when } from "#/lib/format";

type Point = Schemas["Point"];

const axis = (daily: boolean) => (iso: string) => tick(iso, daily);

const grid = <CartesianGrid vertical={false} stroke="var(--chart-grid)" />;

// Recharts makes the plot focusable for keyboard tooltips; the registry wrapper hides its outline.
const focusable =
  "[&_.recharts-surface:focus-visible]:rounded-sm [&_.recharts-surface:focus-visible]:outline-2 [&_.recharts-surface:focus-visible]:outline-solid [&_.recharts-surface:focus-visible]:outline-offset-2 [&_.recharts-surface:focus-visible]:outline-ring";

/**
 * Three or four intervals from zero on a 1, 2, 2.5 or 5 step, so every
 * label is distinct and round at any scale. Recharts' own `tickCount` picks
 * fractional steps that collapse when rounded ("1 ms" twice under 3 ms).
 */
function niceTicks(max: number, minStep = 1): number[] {
  for (let magnitude = minStep; ; magnitude *= 10) {
    for (const m of magnitude >= 10 * minStep ? [1, 2, 2.5, 5] : [1, 2, 5]) {
      const step = m * magnitude;
      const intervals = Math.max(3, Math.ceil(Math.max(max, 0) / step));
      if (intervals <= 4) return Array.from({ length: intervals + 1 }, (_, i) => Number((i * step).toFixed(4)));
    }
  }
}

/** One unit per axis, seconds once the largest value reaches one, with as many decimals as the step needs. */
function durationAxis(max: number) {
  const ticks = niceTicks(max);
  const top = ticks[ticks.length - 1]!;
  const step = ticks[1]!;
  const decimals = step % 1000 === 0 ? 0 : step % 100 === 0 ? 1 : 2;
  const format =
    max >= 1000
      ? (value: number) => `${value === 0 ? 0 : (value / 1000).toFixed(decimals)} s`
      : (value: number) => `${value} ms`;
  return { ticks, domain: [0, top] as [number, number], tickFormatter: format, interval: 0 as const };
}

const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });

function countAxis(max: number) {
  const ticks = niceTicks(max);
  return {
    ticks,
    domain: [0, ticks[ticks.length - 1]!] as [number, number],
    tickFormatter: (value: number) => (value >= 10_000 ? compact.format(value) : count(value)),
    interval: 0 as const,
  };
}

function bytesFormat(bytes: number): string {
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
}

function bytesAxis(maxBytes: number) {
  const inMb = maxBytes >= 1024 * 1024;
  const unit = inMb ? 1024 * 1024 : 1024;
  const scaledMax = Math.max(1, maxBytes / unit);
  const scaledTicks = niceTicks(scaledMax, inMb ? 0.5 : 10);
  const ticks = scaledTicks.map((t) => Math.round(t * unit));
  const top = ticks[ticks.length - 1] ?? unit;
  return {
    ticks,
    domain: [0, top] as [number, number],
    tickFormatter: (value: number) => (value === 0 ? "0" : bytesFormat(value)),
    interval: 0 as const,
  };
}

function clsAxis(max: number) {
  const ticks = niceTicks(Math.max(max, 0.3), 0.05);
  const top = ticks[ticks.length - 1] ?? 0.3;
  return {
    ticks,
    domain: [0, top] as [number, number],
    tickFormatter: (value: number) => (value === 0 ? "0" : value.toFixed(2)),
    interval: 0 as const,
  };
}

const SCORE_AXIS = {
  ticks: [0, 25, 50, 75, 100],
  domain: [0, 100] as [number, number],
  interval: 0 as const,
};

function numberAxis(max: number, unit?: string | null) {
  const ticks = niceTicks(Math.max(max, 1), max > 0 && max < 1 ? 0.05 : 1);
  const top = ticks[ticks.length - 1] ?? 1;
  return {
    ticks,
    domain: [0, top] as [number, number],
    tickFormatter: (value: number) => {
      const base = value >= 10_000 ? compact.format(value) : Number.isInteger(value) ? count(value) : value.toFixed(2);
      return unit ? `${base} ${unit}` : base;
    },
    interval: 0 as const,
  };
}

const tooltipTime = (value: unknown) => when(String(value));

function tooltipTimeWithChanges(byBucket: Map<string, Schemas["ChangeEvent"][]>) {
  return (value: unknown) => {
    const key = String(value);
    const matched = byBucket.get(key);
    if (!matched || matched.length === 0) return when(key);
    return (
      <div className="flex flex-col gap-1">
        <span>{when(key)}</span>
        <div className="flex flex-col gap-1 border-t pt-1 font-normal">
          {matched.slice(0, 3).map((event) => {
            const style = CHANGE_EVENT_KIND_STYLE[event.kind] ?? CHANGE_EVENT_KIND_STYLE.other;
            return (
              <div key={event.id} className="flex items-center gap-1.5 text-[11px] leading-tight">
                <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", style.dotClass)} />
                <span className="text-muted-foreground">{style.label}:</span>
                <span className="max-w-44 truncate font-medium text-foreground">{event.title}</span>
                {event.version && <span className="font-mono text-faint">{event.version}</span>}
              </div>
            );
          })}
          {matched.length > 3 && <span className="text-[11px] text-faint">+{matched.length - 3} more changes</span>}
        </div>
      </div>
    );
  };
}

/** Legend for a chart, placed in its Section's actions. */
export function ChartLegend({ items }: { items: { label: string; color: string; dashed?: boolean }[] }) {
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 type-meta text-muted-foreground">
      {items.map((item) => (
        <span key={item.label} className="flex items-center gap-1.5">
          {item.dashed ? (
            <span aria-hidden className="w-3 border-t-[1.5px] border-dashed" style={{ borderColor: item.color }} />
          ) : (
            <span aria-hidden className="size-2 rounded-[2px]" style={{ background: item.color }} />
          )}
          {item.label}
        </span>
      ))}
    </div>
  );
}

const runsConfig = {
  passed: { label: "Passed", color: "var(--uptime-ok)" },
  degraded: { label: "Degraded", color: "var(--warn)" },
  failures: { label: "Failed", color: "var(--bad)" },
} satisfies ChartConfig;

export function runsLegend(changeCount = 0) {
  return [
    { label: "Passed", color: "var(--uptime-ok)" },
    { label: "Degraded", color: "var(--warn)" },
    { label: "Failed", color: "var(--bad)" },
    ...(changeCount > 0 ? [{ label: `Changes (${count(changeCount)})`, color: "var(--info)", dashed: true }] : []),
  ];
}

/** Runs per bucket, stacked by outcome. */
export function RunsChart({
  series,
  daily = false,
  changeEvents,
  showChangeStrip = false,
  className,
}: {
  series: Point[];
  daily?: boolean;
  changeEvents?: Schemas["ChangeEvent"][];
  showChangeStrip?: boolean;
  className?: string;
}) {
  const data = series.map((point) => ({
    at: point.at,
    passed: point.runs - point.failures - point.degraded,
    degraded: point.degraded,
    failures: point.failures,
  }));
  const max = Math.max(0, ...series.map((point) => point.runs));
  const bucketed = useMemo(() => bucketChangeEvents(series, changeEvents ?? []), [series, changeEvents]);
  return (
    <div className="flex flex-col">
      <ChartContainer config={runsConfig} className={cn("aspect-auto h-44 w-full", focusable, className)}>
        <BarChart data={data} margin={{ top: 4, left: 0, right: 0, bottom: 0 }} barCategoryGap="20%">
          {grid}
          <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
          <YAxis tickLine={false} axisLine={false} width={40} {...countAxis(max)} />
          {bucketed.markers.map((marker) => (
            <ReferenceLine
              key={marker.at}
              x={marker.at}
              stroke={(CHANGE_EVENT_KIND_STYLE[marker.primaryKind] ?? CHANGE_EVENT_KIND_STYLE.other).stroke}
              strokeDasharray="3 3"
              strokeOpacity={0.75}
            />
          ))}
          <ChartTooltip
            cursor={{ fill: "var(--muted)" }}
            content={<ChartTooltipContent labelFormatter={tooltipTimeWithChanges(bucketed.byBucket)} />}
          />
          <Bar dataKey="passed" stackId="runs" fill="var(--color-passed)" maxBarSize={12} isAnimationActive={false} />
          <Bar
            dataKey="degraded"
            stackId="runs"
            fill="var(--color-degraded)"
            maxBarSize={12}
            isAnimationActive={false}
          />
          <Bar
            dataKey="failures"
            stackId="runs"
            fill="var(--color-failures)"
            radius={[2, 2, 0, 0]}
            maxBarSize={12}
            isAnimationActive={false}
          />
        </BarChart>
      </ChartContainer>
      {showChangeStrip && <ChangeEventMarkerStrip events={bucketed.inWindow} />}
    </div>
  );
}

const latencyConfig = {
  p50Ms: { label: "p50", color: "var(--chart-1)" },
  p95Ms: { label: "p95", color: "var(--chart-1)" },
} satisfies ChartConfig;

export function latencyLegend(budget?: number | null, changeCount = 0) {
  return [
    { label: "p50", color: "var(--chart-1)" },
    { label: "p95", color: "var(--chart-1)", dashed: true },
    ...(budget ? [{ label: `Degraded above ${ms(budget)}`, color: "var(--warn)", dashed: true }] : []),
    ...(changeCount > 0 ? [{ label: `Changes (${count(changeCount)})`, color: "var(--info)", dashed: true }] : []),
  ];
}

/** Median and p95 response time per bucket; p95 dashed in the same hue. */
export function LatencyChart({
  series,
  daily = false,
  budget,
  changeEvents,
  showChangeStrip = true,
  className,
}: {
  series: Point[];
  daily?: boolean;
  /** Degraded threshold, drawn as a reference line. */
  budget?: number | null;
  changeEvents?: Schemas["ChangeEvent"][];
  showChangeStrip?: boolean;
  className?: string;
}) {
  const max = Math.max(budget ?? 0, ...series.map((point) => point.p95Ms ?? 0));
  const bucketed = useMemo(() => bucketChangeEvents(series, changeEvents ?? []), [series, changeEvents]);
  return (
    <div className="flex flex-col">
      <ChartContainer config={latencyConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
        <LineChart data={series} margin={{ top: 4, left: 0, right: 4, bottom: 0 }}>
          {grid}
          <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
          <YAxis tickLine={false} axisLine={false} width={52} {...durationAxis(max)} />
          {budget ? <ReferenceLine y={budget} stroke="var(--warn)" strokeDasharray="4 3" /> : null}
          {bucketed.markers.map((marker) => (
            <ReferenceLine
              key={marker.at}
              x={marker.at}
              stroke={(CHANGE_EVENT_KIND_STYLE[marker.primaryKind] ?? CHANGE_EVENT_KIND_STYLE.other).stroke}
              strokeDasharray="3 3"
              strokeOpacity={0.75}
            />
          ))}
          <ChartTooltip
            cursor={{ stroke: "var(--border-strong)" }}
            content={
              <ChartTooltipContent
                labelFormatter={tooltipTimeWithChanges(bucketed.byBucket)}
                formatter={(value, name) => (
                  <span className="flex w-full justify-between gap-4">
                    <span className="text-muted-foreground">
                      {latencyConfig[name as keyof typeof latencyConfig]?.label}
                    </span>
                    <span className="font-mono tabular-nums">{ms(Number(value))}</span>
                  </span>
                )}
              />
            }
          />
          <Line
            dataKey="p95Ms"
            type="monotone"
            stroke="var(--color-p95Ms)"
            strokeWidth={1.5}
            strokeDasharray="4 3"
            dot={false}
            connectNulls
            isAnimationActive={false}
          />
          <Line
            dataKey="p50Ms"
            type="monotone"
            stroke="var(--color-p50Ms)"
            strokeWidth={1.5}
            dot={false}
            connectNulls
            isAnimationActive={false}
          />
        </LineChart>
      </ChartContainer>
      {showChangeStrip && <ChangeEventMarkerStrip events={bucketed.inWindow} />}
    </div>
  );
}

export const vitalsLegend = [
  { label: "LCP", color: "var(--chart-1)" },
  { label: "FCP", color: "var(--chart-2)" },
  { label: "LCP target 2.5 s", color: "var(--warn)", dashed: true },
];

type VitalsMetric = "score" | "paint" | "cls" | "ttfb" | "blocking" | "mainThread" | "transfer";
type VitalsMode = "simulated" | "observed";

const VITALS_METRICS: { value: VitalsMetric; label: string }[] = [
  { value: "score", label: "Lighthouse Score (0–100)" },
  { value: "paint", label: "LCP & FCP" },
  { value: "cls", label: "CLS" },
  { value: "ttfb", label: "TTFB" },
  { value: "blocking", label: "TBT & TTI" },
  { value: "mainThread", label: "Main Thread" },
  { value: "transfer", label: "Transfer Size" },
];

const VITALS_CONFIG = {
  primary: { label: "Primary", color: "var(--chart-1)" },
  secondary: { label: "Secondary", color: "var(--chart-2)" },
} satisfies ChartConfig;

/**
 * Multi-metric Performance & Lighthouse trend chart with Google Good / Needs-Improvement / Poor
 * threshold bands and Simulated vs Observed mode toggle when both exist.
 */
export function VitalsChart({
  points,
  daily = false,
  className,
}: {
  points: Schemas["VitalsPoint"][];
  daily?: boolean;
  className?: string;
}) {
  const hasScore = points.some((p) => p.vitals.score != null || p.vitals.observedScore != null);
  const [metric, setMetric] = useState<VitalsMetric>(hasScore ? "score" : "paint");
  const [mode, setMode] = useState<VitalsMode>("simulated");

  const hasBothModes = useMemo(
    () =>
      points.some(
        (p) =>
          (p.vitals.score != null && p.vitals.observedScore != null) ||
          (p.vitals.simulatedLcpMs != null && p.vitals.lcpMs != null) ||
          (p.vitals.simulatedFcpMs != null && p.vitals.fcpMs != null) ||
          (p.vitals.simulatedTbtMs != null && p.vitals.tbtMs != null) ||
          (p.vitals.simulatedTtiMs != null && p.vitals.ttiMs != null),
      ),
    [points],
  );

  const spec = useMemo(() => {
    const sim = mode === "simulated";
    switch (metric) {
      case "score": {
        const rows = points.map((p) => ({
          at: p.at,
          primary: sim
            ? (p.vitals.score ?? p.vitals.observedScore ?? null)
            : (p.vitals.observedScore ?? p.vitals.score ?? null),
        }));
        return {
          rows,
          primaryLabel: sim ? "Lighthouse score (simulated)" : "Lighthouse score (observed)",
          secondaryLabel: undefined as string | undefined,
          formatValue: (v: number) => `${Math.round(v)} / 100`,
          yAxis: SCORE_AXIS,
          yWidth: 40,
          bands: {
            good: [90, 100] as [number, number],
            warn: [50, 90] as [number, number],
            bad: [0, 50] as [number, number],
          },
          refs: [
            { y: 90, color: "var(--ok)" },
            { y: 50, color: "var(--bad)" },
          ],
          legend: [
            { label: "Score", color: "var(--chart-1)" },
            { label: "Good ≥ 90", color: "var(--ok)", dashed: true },
            { label: "Poor < 50", color: "var(--bad)", dashed: true },
          ],
        };
      }
      case "paint": {
        const rows = points.map((p) => ({
          at: p.at,
          primary: sim ? (p.vitals.simulatedLcpMs ?? p.vitals.lcpMs ?? null) : (p.vitals.lcpMs ?? null),
          secondary: sim ? (p.vitals.simulatedFcpMs ?? p.vitals.fcpMs ?? null) : (p.vitals.fcpMs ?? null),
        }));
        const max = Math.max(4000, ...rows.map((r) => Math.max(r.primary ?? 0, r.secondary ?? 0)));
        const yAxis = durationAxis(max);
        return {
          rows,
          primaryLabel: "LCP",
          secondaryLabel: "FCP",
          formatValue: (v: number) => ms(v),
          yAxis,
          yWidth: 52,
          bands: {
            good: [0, 2500] as [number, number],
            warn: [2500, 4000] as [number, number],
            bad: [4000, yAxis.domain[1]] as [number, number],
          },
          refs: [
            { y: 2500, color: "var(--ok)" },
            { y: 4000, color: "var(--bad)" },
          ],
          legend: [
            { label: "LCP", color: "var(--chart-1)" },
            { label: "FCP", color: "var(--chart-2)" },
            { label: "Good ≤ 2.5 s", color: "var(--ok)", dashed: true },
            { label: "Poor > 4 s", color: "var(--bad)", dashed: true },
          ],
        };
      }
      case "cls": {
        const rows = points.map((p) => ({ at: p.at, primary: p.vitals.cls ?? null }));
        const max = Math.max(0.3, ...rows.map((r) => r.primary ?? 0));
        const yAxis = clsAxis(max);
        return {
          rows,
          primaryLabel: "CLS",
          secondaryLabel: undefined,
          formatValue: (v: number) => v.toFixed(3),
          yAxis,
          yWidth: 46,
          bands: {
            good: [0, 0.1] as [number, number],
            warn: [0.1, 0.25] as [number, number],
            bad: [0.25, yAxis.domain[1]] as [number, number],
          },
          refs: [
            { y: 0.1, color: "var(--ok)" },
            { y: 0.25, color: "var(--bad)" },
          ],
          legend: [
            { label: "CLS", color: "var(--chart-1)" },
            { label: "Good ≤ 0.10", color: "var(--ok)", dashed: true },
            { label: "Poor > 0.25", color: "var(--bad)", dashed: true },
          ],
        };
      }
      case "ttfb": {
        const rows = points.map((p) => ({ at: p.at, primary: p.vitals.ttfbMs ?? null }));
        const max = Math.max(1800, ...rows.map((r) => r.primary ?? 0));
        const yAxis = durationAxis(max);
        return {
          rows,
          primaryLabel: "TTFB",
          secondaryLabel: undefined,
          formatValue: (v: number) => ms(v),
          yAxis,
          yWidth: 52,
          bands: {
            good: [0, 800] as [number, number],
            warn: [800, 1800] as [number, number],
            bad: [1800, yAxis.domain[1]] as [number, number],
          },
          refs: [
            { y: 800, color: "var(--ok)" },
            { y: 1800, color: "var(--bad)" },
          ],
          legend: [
            { label: "TTFB", color: "var(--chart-1)" },
            { label: "Good ≤ 800 ms", color: "var(--ok)", dashed: true },
            { label: "Poor > 1.8 s", color: "var(--bad)", dashed: true },
          ],
        };
      }
      case "blocking": {
        const rows = points.map((p) => ({
          at: p.at,
          primary: sim ? (p.vitals.simulatedTbtMs ?? p.vitals.tbtMs ?? null) : (p.vitals.tbtMs ?? null),
          secondary: sim ? (p.vitals.simulatedTtiMs ?? p.vitals.ttiMs ?? null) : (p.vitals.ttiMs ?? null),
        }));
        const max = Math.max(600, ...rows.map((r) => Math.max(r.primary ?? 0, r.secondary ?? 0)));
        const yAxis = durationAxis(max);
        return {
          rows,
          primaryLabel: "TBT",
          secondaryLabel: "TTI",
          formatValue: (v: number) => ms(v),
          yAxis,
          yWidth: 52,
          bands: {
            good: [0, 200] as [number, number],
            warn: [200, 600] as [number, number],
            bad: [600, yAxis.domain[1]] as [number, number],
          },
          refs: [
            { y: 200, color: "var(--ok)" },
            { y: 600, color: "var(--bad)" },
          ],
          legend: [
            { label: "TBT", color: "var(--chart-1)" },
            { label: "TTI", color: "var(--chart-2)" },
            { label: "TBT Good ≤ 200 ms", color: "var(--ok)", dashed: true },
            { label: "TBT Poor > 600 ms", color: "var(--bad)", dashed: true },
          ],
        };
      }
      case "mainThread": {
        const rows = points.map((p) => ({
          at: p.at,
          primary: p.vitals.mainThreadMs ?? null,
        }));
        const max = Math.max(2000, ...rows.map((r) => r.primary ?? 0));
        const yAxis = durationAxis(max);
        return {
          rows,
          primaryLabel: "Main thread work",
          secondaryLabel: undefined,
          formatValue: (v: number) => ms(v),
          yAxis,
          yWidth: 52,
          bands: {
            good: [0, 2000] as [number, number],
            warn: [2000, Math.min(4000, yAxis.domain[1])] as [number, number],
            bad: yAxis.domain[1] > 4000 ? ([4000, yAxis.domain[1]] as [number, number]) : undefined,
          },
          refs: [{ y: 2000, color: "var(--ok)" }],
          legend: [
            { label: "Main thread", color: "var(--chart-1)" },
            { label: "Target ≤ 2 s", color: "var(--ok)", dashed: true },
          ],
        };
      }
      case "transfer": {
        const rows = points.map((p) => ({
          at: p.at,
          primary: p.vitals.transferBytes,
        }));
        const max = Math.max(1024, ...rows.map((r) => r.primary));
        const yAxis = bytesAxis(max);
        return {
          rows,
          primaryLabel: "Transfer size",
          secondaryLabel: undefined,
          formatValue: (v: number) => bytesFormat(v),
          yAxis,
          yWidth: 64,
          bands: undefined,
          refs: [],
          legend: [{ label: "Transfer size", color: "var(--chart-1)" }],
        };
      }
    }
  }, [metric, mode, points]);

  const modeApplies = metric === "score" || metric === "paint" || metric === "blocking";

  if (points.length === 0) {
    return (
      <div className="flex h-52 items-center justify-center type-meta text-muted-foreground">
        No performance samples in this time range.
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2 px-2">
        <div role="tablist" aria-label="Performance metric" className="flex flex-wrap items-center gap-1">
          {VITALS_METRICS.map((item) => {
            const active = metric === item.value;
            return (
              <button
                key={item.value}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setMetric(item.value)}
                className={cn(
                  "rounded-md border px-2.5 py-1 type-label transition-colors duration-(--duration-fast) focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                  active
                    ? "border-foreground/20 bg-accent text-foreground"
                    : "border-transparent text-muted-foreground hover:bg-muted hover:text-foreground",
                )}
              >
                {item.label}
              </button>
            );
          })}
        </div>
        {hasBothModes && modeApplies && (
          <SegmentedControl
            label="Measurement mode"
            size="sm"
            value={mode}
            onChange={setMode}
            items={[
              { value: "simulated", label: "Simulated" },
              { value: "observed", label: "Observed" },
            ]}
          />
        )}
      </div>

      <ChartContainer config={VITALS_CONFIG} className={cn("aspect-auto h-52 w-full", focusable, className)}>
        <LineChart data={spec.rows} margin={{ top: 6, left: 0, right: 6, bottom: 0 }}>
          {grid}
          {spec.bands?.good && (
            <ReferenceArea y1={spec.bands.good[0]} y2={spec.bands.good[1]} fill="var(--ok)" fillOpacity={0.06} />
          )}
          {spec.bands?.warn && (
            <ReferenceArea y1={spec.bands.warn[0]} y2={spec.bands.warn[1]} fill="var(--warn)" fillOpacity={0.05} />
          )}
          {spec.bands?.bad && (
            <ReferenceArea y1={spec.bands.bad[0]} y2={spec.bands.bad[1]} fill="var(--bad)" fillOpacity={0.05} />
          )}
          <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
          <YAxis tickLine={false} axisLine={false} width={spec.yWidth} {...spec.yAxis} />
          {spec.refs.map((ref) => (
            <ReferenceLine key={ref.y} y={ref.y} stroke={ref.color} strokeDasharray="4 3" strokeOpacity={0.7} />
          ))}
          <ChartTooltip
            cursor={{ stroke: "var(--border-strong)" }}
            content={
              <ChartTooltipContent
                labelFormatter={tooltipTime}
                formatter={(value, name) => (
                  <span className="flex w-full justify-between gap-4">
                    <span className="text-muted-foreground">
                      {name === "secondary" ? spec.secondaryLabel : spec.primaryLabel}
                    </span>
                    <span className="font-mono tabular-nums">{spec.formatValue(Number(value))}</span>
                  </span>
                )}
              />
            }
          />
          <Line
            dataKey="primary"
            type="monotone"
            stroke="var(--color-primary)"
            dot={false}
            strokeWidth={1.75}
            connectNulls
            isAnimationActive={false}
          />
          {spec.secondaryLabel && (
            <Line
              dataKey="secondary"
              type="monotone"
              stroke="var(--color-secondary)"
              dot={false}
              strokeWidth={1.5}
              connectNulls
              isAnimationActive={false}
            />
          )}
        </LineChart>
      </ChartContainer>

      <div className="px-2 pb-1">
        <ChartLegend items={spec.legend} />
      </div>
    </div>
  );
}

const a11yScoresConfig = {
  lighthouseScore: { label: "Accessibility", color: "var(--chart-1)" },
  seo: { label: "SEO", color: "var(--chart-2)" },
  bestPractices: { label: "Best Practices", color: "var(--chart-3)" },
  security: { label: "Security", color: "var(--chart-4)" },
} satisfies ChartConfig;

const a11yViolationsConfig = {
  critical: { label: "Critical", color: "var(--bad)" },
  serious: { label: "Serious", color: "var(--warn)" },
  moderate: { label: "Moderate", color: "var(--chart-3)" },
  minor: { label: "Minor", color: "var(--chart-5)" },
} satisfies ChartConfig;

const A11Y_SCORES_LEGEND = [
  { label: "Accessibility", color: "var(--chart-1)" },
  { label: "SEO", color: "var(--chart-2)" },
  { label: "Best Practices", color: "var(--chart-3)" },
  { label: "Security", color: "var(--chart-4)" },
];

const A11Y_VIOLATIONS_LEGEND = [
  { label: "Critical", color: "var(--bad)" },
  { label: "Serious", color: "var(--warn)" },
  { label: "Moderate", color: "var(--chart-3)" },
  { label: "Minor", color: "var(--chart-5)" },
];

/** Dual-view Accessibility audit trend chart: 0–100 category scores or stacked violation counts. */
export function AccessibilityTrendsChart({
  points,
  daily = false,
  className,
}: {
  points: Schemas["AccessibilityTrendPoint"][];
  daily?: boolean;
  className?: string;
}) {
  const [view, setView] = useState<"scores" | "violations">("scores");
  const maxViolations = useMemo(
    () => Math.max(1, ...points.map((p) => p.critical + p.serious + p.moderate + p.minor)),
    [points],
  );

  if (points.length === 0) {
    return (
      <div className="flex h-52 items-center justify-center type-meta text-muted-foreground">
        No accessibility audit samples in this time range.
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2 px-2">
        <SegmentedControl
          label="Accessibility view"
          size="sm"
          value={view}
          onChange={setView}
          items={[
            { value: "scores", label: "Scores" },
            { value: "violations", label: "Violations" },
          ]}
        />
        <ChartLegend items={view === "scores" ? A11Y_SCORES_LEGEND : A11Y_VIOLATIONS_LEGEND} />
      </div>

      {view === "scores" ? (
        <ChartContainer config={a11yScoresConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
          <LineChart data={points} margin={{ top: 6, left: 0, right: 6, bottom: 0 }}>
            {grid}
            <ReferenceArea y1={90} y2={100} fill="var(--ok)" fillOpacity={0.06} />
            <ReferenceArea y1={50} y2={90} fill="var(--warn)" fillOpacity={0.05} />
            <ReferenceArea y1={0} y2={50} fill="var(--bad)" fillOpacity={0.05} />
            <XAxis dataKey="startedAt" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
            <YAxis tickLine={false} axisLine={false} width={40} {...SCORE_AXIS} />
            <ReferenceLine y={90} stroke="var(--ok)" strokeDasharray="4 3" strokeOpacity={0.7} />
            <ReferenceLine y={50} stroke="var(--bad)" strokeDasharray="4 3" strokeOpacity={0.7} />
            <ChartTooltip
              cursor={{ stroke: "var(--border-strong)" }}
              content={
                <ChartTooltipContent
                  labelFormatter={tooltipTime}
                  formatter={(value, name) => (
                    <span className="flex w-full justify-between gap-4">
                      <span className="text-muted-foreground">
                        {a11yScoresConfig[name as keyof typeof a11yScoresConfig]?.label ?? String(name)}
                      </span>
                      <span className="font-mono tabular-nums">{Math.round(Number(value))} / 100</span>
                    </span>
                  )}
                />
              }
            />
            <Line
              dataKey="lighthouseScore"
              type="monotone"
              stroke="var(--color-lighthouseScore)"
              strokeWidth={1.75}
              dot={false}
              connectNulls
              isAnimationActive={false}
            />
            <Line
              dataKey="seo"
              type="monotone"
              stroke="var(--color-seo)"
              strokeWidth={1.5}
              dot={false}
              connectNulls
              isAnimationActive={false}
            />
            <Line
              dataKey="bestPractices"
              type="monotone"
              stroke="var(--color-bestPractices)"
              strokeWidth={1.5}
              dot={false}
              connectNulls
              isAnimationActive={false}
            />
            <Line
              dataKey="security"
              type="monotone"
              stroke="var(--color-security)"
              strokeWidth={1.5}
              dot={false}
              connectNulls
              isAnimationActive={false}
            />
          </LineChart>
        </ChartContainer>
      ) : (
        <ChartContainer config={a11yViolationsConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
          <BarChart data={points} margin={{ top: 6, left: 0, right: 6, bottom: 0 }} barCategoryGap="20%">
            {grid}
            <XAxis dataKey="startedAt" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
            <YAxis tickLine={false} axisLine={false} width={40} {...countAxis(maxViolations)} />
            <ChartTooltip
              cursor={{ fill: "var(--muted)" }}
              content={<ChartTooltipContent labelFormatter={tooltipTime} />}
            />
            <Bar
              dataKey="critical"
              stackId="violations"
              fill="var(--color-critical)"
              maxBarSize={14}
              isAnimationActive={false}
            />
            <Bar
              dataKey="serious"
              stackId="violations"
              fill="var(--color-serious)"
              maxBarSize={14}
              isAnimationActive={false}
            />
            <Bar
              dataKey="moderate"
              stackId="violations"
              fill="var(--color-moderate)"
              maxBarSize={14}
              isAnimationActive={false}
            />
            <Bar
              dataKey="minor"
              stackId="violations"
              fill="var(--color-minor)"
              radius={[2, 2, 0, 0]}
              maxBarSize={14}
              isAnimationActive={false}
            />
          </BarChart>
        </ChartContainer>
      )}
    </div>
  );
}

const httpTimingsConfig = {
  dnsMs: { label: "DNS", color: "var(--chart-1)" },
  connectMs: { label: "Connect", color: "var(--chart-2)" },
  tlsMs: { label: "TLS", color: "var(--chart-3)" },
  firstByteMs: { label: "TTFB", color: "var(--chart-4)" },
  downloadMs: { label: "Download", color: "var(--chart-5)" },
} satisfies ChartConfig;

export const httpTimingsLegend = [
  { label: "DNS", color: "var(--chart-1)" },
  { label: "Connect", color: "var(--chart-2)" },
  { label: "TLS", color: "var(--chart-3)" },
  { label: "TTFB", color: "var(--chart-4)" },
  { label: "Download", color: "var(--chart-5)" },
];

/** Stacked HTTP phase breakdown (DNS, Connect, TLS, TTFB, Download) over time. */
export function HttpTimingsChart({
  points,
  daily = false,
  className,
}: {
  points: Schemas["TimingPoint"][];
  daily?: boolean;
  className?: string;
}) {
  const data = useMemo(
    () =>
      points.map((p) => ({
        at: p.at,
        dnsMs: p.dnsMs ?? 0,
        connectMs: p.connectMs ?? 0,
        tlsMs: p.tlsMs ?? 0,
        firstByteMs: p.firstByteMs ?? 0,
        downloadMs: p.downloadMs ?? 0,
      })),
    [points],
  );
  const max = useMemo(
    () => Math.max(1, ...data.map((d) => d.dnsMs + d.connectMs + d.tlsMs + d.firstByteMs + d.downloadMs)),
    [data],
  );

  if (points.length === 0) {
    return (
      <div className="flex h-48 items-center justify-center type-meta text-muted-foreground">
        No HTTP timing samples in this time range.
      </div>
    );
  }

  return (
    <ChartContainer config={httpTimingsConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
      <BarChart data={data} margin={{ top: 6, left: 0, right: 6, bottom: 0 }} barCategoryGap="20%">
        {grid}
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
        <YAxis tickLine={false} axisLine={false} width={52} {...durationAxis(max)} />
        <ChartTooltip
          cursor={{ fill: "var(--muted)" }}
          content={
            <ChartTooltipContent
              labelFormatter={tooltipTime}
              formatter={(value, name) => (
                <span className="flex w-full justify-between gap-4">
                  <span className="text-muted-foreground">
                    {httpTimingsConfig[name as keyof typeof httpTimingsConfig]?.label ?? String(name)}
                  </span>
                  <span className="font-mono tabular-nums">{ms(Number(value))}</span>
                </span>
              )}
            />
          }
        />
        <Bar dataKey="dnsMs" stackId="phases" fill="var(--color-dnsMs)" maxBarSize={14} isAnimationActive={false} />
        <Bar
          dataKey="connectMs"
          stackId="phases"
          fill="var(--color-connectMs)"
          maxBarSize={14}
          isAnimationActive={false}
        />
        <Bar dataKey="tlsMs" stackId="phases" fill="var(--color-tlsMs)" maxBarSize={14} isAnimationActive={false} />
        <Bar
          dataKey="firstByteMs"
          stackId="phases"
          fill="var(--color-firstByteMs)"
          maxBarSize={14}
          isAnimationActive={false}
        />
        <Bar
          dataKey="downloadMs"
          stackId="phases"
          fill="var(--color-downloadMs)"
          radius={[2, 2, 0, 0]}
          maxBarSize={14}
          isAnimationActive={false}
        />
      </BarChart>
    </ChartContainer>
  );
}

const CHART_PALETTE = [
  "var(--chart-1)",
  "var(--chart-2)",
  "var(--chart-3)",
  "var(--chart-4)",
  "var(--chart-5)",
] as const;

function formatMetricValue(value: number, unit?: string | null): string {
  if (unit === "ms") return ms(value);
  const rounded = Number.isInteger(value) ? count(value) : Number(value.toFixed(2)).toLocaleString("en");
  return unit ? `${rounded} ${unit}` : rounded;
}

function formatBudgetBounds(budget: Schemas["MetricBudget"], unit?: string | null): string | null {
  const hasMin = budget.min != null;
  const hasMax = budget.max != null;
  if (hasMin && hasMax) return `${formatMetricValue(budget.min!, unit)} – ${formatMetricValue(budget.max!, unit)}`;
  if (hasMax) return `≤ ${formatMetricValue(budget.max!, unit)}`;
  if (hasMin) return `≥ ${formatMetricValue(budget.min!, unit)}`;
  return null;
}

function metricBreached(value: number, budget?: Schemas["MetricBudget"]): boolean {
  if (!budget) return false;
  if (budget.max != null && value > budget.max) return true;
  if (budget.min != null && value < budget.min) return true;
  return false;
}

/** Multi-metric mean line chart for `check.metric()` browser script metrics, with summary stats and `metricBudgets` thresholds. */
export function CustomMetricsChart({
  metrics,
  budgets = [],
  daily = false,
  className,
}: {
  metrics: Schemas["MetricHistory"][];
  budgets?: Schemas["MetricBudget"][];
  daily?: boolean;
  className?: string;
}) {
  const [selected, setSelected] = useState<string>("all");

  const budgetByName = useMemo(() => new Map(budgets.map((budget) => [budget.name, budget])), [budgets]);

  // Fall back to "all" (or the single metric) if the selected metric disappears when switching time windows.
  const effectiveSelected = useMemo(() => {
    if (metrics.length <= 1) return metrics[0]?.name ?? "all";
    if (selected === "all") return "all";
    return metrics.some((m) => m.name === selected) ? selected : "all";
  }, [metrics, selected]);

  const activeMetrics = useMemo(
    () => (effectiveSelected === "all" ? metrics.slice(0, 5) : metrics.filter((m) => m.name === effectiveSelected)),
    [metrics, effectiveSelected],
  );

  const singleMetric = activeMetrics.length === 1 ? activeMetrics[0] : undefined;

  const { rows, max, config, legend, commonUnit, referenceLines } = useMemo(() => {
    const byTime = new Map<string, Record<string, string | number>>();
    let peak = 0;
    const cfg: ChartConfig = {};
    const leg: { label: string; color: string; dashed?: boolean }[] = [];

    activeMetrics.forEach((metric, index) => {
      const key = `m_${index}`;
      const color = CHART_PALETTE[index % CHART_PALETTE.length]!;
      cfg[key] = { label: metric.name, color };
      leg.push({ label: metric.unit ? `${metric.name} (${metric.unit})` : metric.name, color });
      for (const pt of metric.series) {
        const existing = byTime.get(pt.at) ?? { at: pt.at };
        existing[key] = pt.mean;
        if (activeMetrics.length === 1) {
          existing._min = pt.min;
          existing._max = pt.max;
          existing._samples = pt.samples;
        }
        byTime.set(pt.at, existing);
        if (pt.mean > peak) peak = pt.mean;
      }
    });

    const sorted = [...byTime.values()].sort((a, b) => String(a.at).localeCompare(String(b.at)));
    const units = new Set(activeMetrics.map((m) => m.unit ?? ""));
    const sharedUnit = units.size === 1 ? (activeMetrics[0]?.unit ?? null) : null;

    // Show dashed budget reference lines when focusing one metric, or when exactly one active metric carries a budget on a shared unit.
    const refs: { key: string; value: number; label: string }[] = [];
    const budgetedActive = activeMetrics.filter((m) => budgetByName.has(m.name));
    const refTarget =
      activeMetrics.length === 1
        ? activeMetrics[0]
        : units.size === 1 && budgetedActive.length === 1
          ? budgetedActive[0]
          : undefined;
    if (refTarget) {
      const budget = budgetByName.get(refTarget.name);
      if (budget?.max != null) {
        const label =
          activeMetrics.length === 1
            ? `Max budget (${formatMetricValue(budget.max, refTarget.unit)})`
            : `${refTarget.name} max (${formatMetricValue(budget.max, refTarget.unit)})`;
        refs.push({ key: `${refTarget.name}-max`, value: budget.max, label });
        leg.push({ label, color: "var(--bad)", dashed: true });
        if (budget.max > peak) peak = budget.max;
      }
      if (budget?.min != null) {
        const label =
          activeMetrics.length === 1
            ? `Min budget (${formatMetricValue(budget.min, refTarget.unit)})`
            : `${refTarget.name} min (${formatMetricValue(budget.min, refTarget.unit)})`;
        refs.push({ key: `${refTarget.name}-min`, value: budget.min, label });
        leg.push({ label, color: "var(--bad)", dashed: true });
        if (budget.min > peak) peak = budget.min;
      }
    }

    return { rows: sorted, max: peak, config: cfg, legend: leg, commonUnit: sharedUnit, referenceLines: refs };
  }, [activeMetrics, budgetByName]);

  if (metrics.length === 0 && budgets.length === 0) return null;

  if (metrics.length === 0) {
    return (
      <div className="flex flex-col gap-3 px-2 py-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="type-meta text-muted-foreground">No custom metric samples in this time range.</p>
          <span className="type-label text-faint">
            {budgets.length} {budgets.length === 1 ? "budget" : "budgets"} configured
          </span>
        </div>
        <div className="flex flex-wrap gap-2">
          {budgets.map((budget) => {
            const bounds = formatBudgetBounds(budget);
            return (
              <span
                key={budget.name}
                className="inline-flex items-center gap-1.5 rounded-sm border bg-sunken px-2 py-0.5 font-mono type-meta text-muted-foreground"
              >
                <span className="text-foreground">{budget.name}</span>
                {bounds && <span className="tabular-nums">{bounds}</span>}
              </span>
            );
          })}
        </div>
      </div>
    );
  }

  const hasBudgets = budgets.length > 0;
  const colorByName = new Map(metrics.slice(0, 5).map((m, i) => [m.name, CHART_PALETTE[i % CHART_PALETTE.length]!]));

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2 px-2">
        {metrics.length > 1 ? (
          <div role="tablist" aria-label="Custom metric" className="flex flex-wrap items-center gap-1">
            <button
              type="button"
              role="tab"
              aria-selected={effectiveSelected === "all"}
              onClick={() => setSelected("all")}
              className={cn(
                "rounded-md border px-2.5 py-1 type-label transition-colors duration-(--duration-fast)",
                effectiveSelected === "all"
                  ? "border-foreground/20 bg-accent text-foreground"
                  : "border-transparent text-muted-foreground hover:bg-muted hover:text-foreground",
              )}
            >
              All ({Math.min(metrics.length, 5)})
            </button>
            {metrics.map((m) => (
              <button
                key={m.name}
                type="button"
                role="tab"
                aria-selected={effectiveSelected === m.name}
                onClick={() => setSelected(m.name)}
                className={cn(
                  "rounded-md border px-2.5 py-1 font-mono type-label transition-colors duration-(--duration-fast)",
                  effectiveSelected === m.name
                    ? "border-foreground/20 bg-accent text-foreground"
                    : "border-transparent text-muted-foreground hover:bg-muted hover:text-foreground",
                )}
              >
                {m.name}
              </button>
            ))}
          </div>
        ) : (
          <span className="font-mono type-meta text-muted-foreground">
            {metrics[0]!.name}
            {metrics[0]!.unit ? ` (${metrics[0]!.unit})` : ""}
          </span>
        )}
        <ChartLegend items={legend} />
      </div>

      <ChartContainer config={config} className={cn("aspect-auto h-52 w-full", focusable, className)}>
        <LineChart data={rows} margin={{ top: 6, left: 0, right: 6, bottom: 0 }}>
          {grid}
          <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={axis(daily)} minTickGap={48} />
          <YAxis
            tickLine={false}
            axisLine={false}
            width={commonUnit ? 64 : 48}
            {...(commonUnit === "ms" ? durationAxis(max) : numberAxis(max, commonUnit))}
          />
          {referenceLines.map((line) => (
            <ReferenceLine key={line.key} y={line.value} stroke="var(--bad)" strokeDasharray="4 3" />
          ))}
          <ChartTooltip
            cursor={{ stroke: "var(--border-strong)" }}
            content={
              <ChartTooltipContent
                labelFormatter={tooltipTime}
                formatter={(value, name, item) => {
                  const idx = Number(String(name).replace("m_", ""));
                  const m = activeMetrics[idx];
                  const num = Number(value);
                  const formatted = formatMetricValue(num, m?.unit);
                  const payload = item?.payload as { _min?: number; _max?: number; _samples?: number } | undefined;
                  if (singleMetric && payload && payload._min != null && payload._max != null) {
                    const budget = budgetByName.get(singleMetric.name);
                    const breached = metricBreached(num, budget);
                    return (
                      <span className="flex w-full flex-col gap-0.5">
                        <span className="flex justify-between gap-4">
                          <span className="text-muted-foreground">{singleMetric.name}</span>
                          <span className={cn("font-mono tabular-nums", breached && "text-bad-foreground")}>
                            {formatted}
                          </span>
                        </span>
                        <span className="flex justify-between gap-4 text-faint">
                          <span>Range</span>
                          <span className="font-mono tabular-nums">
                            {formatMetricValue(payload._min, singleMetric.unit)} –{" "}
                            {formatMetricValue(payload._max, singleMetric.unit)}
                          </span>
                        </span>
                        {payload._samples != null && (
                          <span className="flex justify-between gap-4 text-faint">
                            <span>Samples</span>
                            <span className="font-mono tabular-nums">{count(payload._samples)}</span>
                          </span>
                        )}
                      </span>
                    );
                  }
                  return (
                    <span className="flex w-full justify-between gap-4">
                      <span className="text-muted-foreground">{m?.name ?? String(name)}</span>
                      <span className="font-mono tabular-nums">{formatted}</span>
                    </span>
                  );
                }}
              />
            }
          />
          {activeMetrics.map((metric, index) => {
            const key = `m_${index}`;
            return (
              <Line
                key={metric.name}
                dataKey={key}
                type="monotone"
                stroke={`var(--color-${key})`}
                strokeWidth={1.5}
                dot={false}
                connectNulls
                isAnimationActive={false}
              />
            );
          })}
        </LineChart>
      </ChartContainer>

      <div className="overflow-x-auto border-t">
        <table className="w-full border-collapse text-left">
          <thead>
            <tr className="border-b bg-sunken type-label text-muted-foreground">
              <th className="py-2 pr-3 pl-3 font-medium">Metric</th>
              <th className="px-3 py-2 text-right font-medium">Latest</th>
              <th className="px-3 py-2 text-right font-medium">Min</th>
              <th className="px-3 py-2 text-right font-medium">Avg</th>
              <th className="px-3 py-2 text-right font-medium">Max</th>
              {hasBudgets && <th className="py-2 pr-3 pl-3 text-right font-medium">Budget</th>}
            </tr>
          </thead>
          <tbody className="divide-y type-meta">
            {metrics.map((metric) => {
              const latest = metric.series.at(-1)?.mean ?? metric.mean;
              const budget = budgetByName.get(metric.name);
              const bounds = budget ? formatBudgetBounds(budget, metric.unit) : null;
              const latestOver = metricBreached(latest, budget);
              const windowOver =
                (budget?.max != null && metric.max > budget.max) || (budget?.min != null && metric.min < budget.min);
              const isFocused = effectiveSelected === metric.name;
              const swatch =
                effectiveSelected === metric.name
                  ? CHART_PALETTE[0]
                  : (colorByName.get(metric.name) ?? "var(--muted-foreground)");

              return (
                <tr
                  key={metric.name}
                  className={cn(
                    "transition-colors duration-(--duration-fast)",
                    metrics.length > 1 && "hover:bg-muted/50",
                    isFocused && metrics.length > 1 && "bg-accent/50",
                  )}
                >
                  <td className="py-2 pr-3 pl-3">
                    {metrics.length > 1 ? (
                      <button
                        type="button"
                        onClick={() => setSelected(isFocused ? "all" : metric.name)}
                        className="inline-flex items-center gap-2 text-left font-mono text-foreground hover:text-link"
                      >
                        <span aria-hidden className="size-2 shrink-0 rounded-[2px]" style={{ background: swatch }} />
                        <span>{metric.name}</span>
                        {metric.unit && <span className="font-sans text-faint">({metric.unit})</span>}
                      </button>
                    ) : (
                      <span className="inline-flex items-center gap-2 font-mono text-foreground">
                        <span aria-hidden className="size-2 shrink-0 rounded-[2px]" style={{ background: swatch }} />
                        <span>{metric.name}</span>
                        {metric.unit && <span className="font-sans text-faint">({metric.unit})</span>}
                      </span>
                    )}
                  </td>
                  <td
                    className={cn(
                      "px-3 py-2 text-right font-mono font-medium tabular-nums",
                      latestOver ? "text-bad-foreground" : "text-foreground",
                    )}
                  >
                    {formatMetricValue(latest, metric.unit)}
                  </td>
                  <td className="px-3 py-2 text-right font-mono text-muted-foreground tabular-nums">
                    {formatMetricValue(metric.min, metric.unit)}
                  </td>
                  <td className="px-3 py-2 text-right font-mono text-muted-foreground tabular-nums">
                    {formatMetricValue(metric.mean, metric.unit)}
                  </td>
                  <td
                    className={cn(
                      "px-3 py-2 text-right font-mono tabular-nums",
                      budget?.max != null && metric.max > budget.max ? "text-bad-foreground" : "text-muted-foreground",
                    )}
                  >
                    {formatMetricValue(metric.max, metric.unit)}
                  </td>
                  {hasBudgets && (
                    <td
                      className={cn(
                        "py-2 pr-3 pl-3 text-right font-mono tabular-nums",
                        windowOver ? "text-bad-foreground" : "text-muted-foreground",
                      )}
                    >
                      {bounds ?? <span className="text-faint">—</span>}
                    </td>
                  )}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}

const locationLatencyConfig = {
  p50Ms: { label: "p50", color: "var(--chart-1)" },
  p95Ms: { label: "p95", color: "var(--chart-2)" },
  p99Ms: { label: "p99", color: "var(--chart-3)" },
} satisfies ChartConfig;

export const locationLatencyLegend = [
  { label: "p50", color: "var(--chart-1)" },
  { label: "p95", color: "var(--chart-2)" },
  { label: "p99", color: "var(--chart-3)" },
];

/** Horizontal grouped bar chart comparing p50 / p95 / p99 latency across locations. */
export function LocationLatencyChart({
  locations,
  className,
}: {
  locations: { name: string; p50Ms?: number | null; p95Ms?: number | null; p99Ms?: number | null }[];
  className?: string;
}) {
  const data = useMemo(
    () =>
      locations.map((loc) => ({
        name: loc.name,
        p50Ms: loc.p50Ms ?? 0,
        p95Ms: loc.p95Ms ?? 0,
        p99Ms: loc.p99Ms ?? 0,
      })),
    [locations],
  );
  const max = useMemo(() => Math.max(1, ...data.map((d) => Math.max(d.p50Ms, d.p95Ms, d.p99Ms))), [data]);
  const height = Math.max(150, locations.length * 42 + 32);

  if (locations.length === 0) return null;

  return (
    <ChartContainer
      config={locationLatencyConfig}
      className={cn("aspect-auto w-full", focusable, className)}
      style={{ height }}
    >
      <BarChart data={data} layout="vertical" margin={{ top: 4, left: 4, right: 16, bottom: 0 }} barGap={2}>
        <CartesianGrid horizontal={false} stroke="var(--chart-grid)" />
        <XAxis type="number" tickLine={false} axisLine={false} {...durationAxis(max)} />
        <YAxis type="category" dataKey="name" tickLine={false} axisLine={false} width={120} tick={{ fontSize: 12 }} />
        <ChartTooltip
          cursor={{ fill: "var(--muted)" }}
          content={
            <ChartTooltipContent
              formatter={(value, name) => (
                <span className="flex w-full justify-between gap-4">
                  <span className="text-muted-foreground">
                    {locationLatencyConfig[name as keyof typeof locationLatencyConfig]?.label ?? String(name)}
                  </span>
                  <span className="font-mono tabular-nums">{ms(Number(value))}</span>
                </span>
              )}
            />
          }
        />
        <Bar
          dataKey="p50Ms"
          fill="var(--color-p50Ms)"
          radius={[0, 2, 2, 0]}
          maxBarSize={10}
          isAnimationActive={false}
        />
        <Bar
          dataKey="p95Ms"
          fill="var(--color-p95Ms)"
          radius={[0, 2, 2, 0]}
          maxBarSize={10}
          isAnimationActive={false}
        />
        <Bar
          dataKey="p99Ms"
          fill="var(--color-p99Ms)"
          radius={[0, 2, 2, 0]}
          maxBarSize={10}
          isAnimationActive={false}
        />
      </BarChart>
    </ChartContainer>
  );
}

const burnDownConfig = {
  budgetRemainingPct: { label: "Error budget left", color: "var(--chart-1)" },
} satisfies ChartConfig;

/** Daily error-budget remaining % burn-down area chart (100% -> 0% threshold). */
export function BurnDownChart({ points, className }: { points: Schemas["BurnDownPoint"][]; className?: string }) {
  const minVal = useMemo(() => Math.min(0, ...points.map((p) => p.budgetRemainingPct)), [points]);
  const lastPct = points.at(-1)?.budgetRemainingPct ?? 100;
  const strokeColor = lastPct < 0 ? "var(--bad)" : lastPct < 25 ? "var(--warn)" : "var(--chart-1)";

  const yDomain = useMemo((): { domain: [number, number]; ticks: number[] } => {
    if (minVal >= 0) return { domain: [0, 100], ticks: [0, 25, 50, 75, 100] };
    const negStep = minVal <= -100 ? 100 : minVal <= -50 ? 50 : 25;
    const floor = Math.floor(minVal / negStep) * negStep;
    return { domain: [floor, 100], ticks: [floor, 0, 50, 100] };
  }, [minVal]);

  if (points.length === 0) return null;

  return (
    <ChartContainer config={burnDownConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
      <AreaChart data={points} margin={{ top: 8, left: 0, right: 8, bottom: 0 }}>
        {grid}
        <XAxis
          dataKey="date"
          tickLine={false}
          axisLine={false}
          minTickGap={40}
          tickFormatter={(d: string) => calendarDay(d)}
        />
        <YAxis
          tickLine={false}
          axisLine={false}
          width={48}
          domain={yDomain.domain}
          ticks={yDomain.ticks}
          interval={0}
          tickFormatter={(v: number) => `${v}%`}
        />
        <ReferenceLine y={0} stroke="var(--bad)" strokeDasharray="4 3" />
        <ReferenceLine y={25} stroke="var(--warn)" strokeDasharray="3 3" strokeOpacity={0.6} />
        <ChartTooltip
          cursor={{ stroke: "var(--border-strong)" }}
          content={
            <ChartTooltipContent
              labelFormatter={(value) => calendarDay(String(value), { year: true })}
              formatter={(value, _name, item) => {
                const payload = item?.payload as Schemas["BurnDownPoint"] | undefined;
                const pct = Number(value);
                return (
                  <span className="flex w-full flex-col gap-0.5">
                    <span className="flex justify-between gap-4">
                      <span className="text-muted-foreground">Budget left</span>
                      <span className={cn("font-mono tabular-nums", pct < 0 && "text-bad-foreground")}>
                        {pct.toFixed(1)}%
                      </span>
                    </span>
                    {payload && payload.downtimeMinutes > 0 && (
                      <span className="flex justify-between gap-4">
                        <span className="text-muted-foreground">Day downtime</span>
                        <span className="font-mono tabular-nums">{ms(payload.downtimeMinutes * 60_000)}</span>
                      </span>
                    )}
                  </span>
                );
              }}
            />
          }
        />
        <Area
          dataKey="budgetRemainingPct"
          type="monotone"
          stroke={strokeColor}
          fill={strokeColor}
          fillOpacity={0.12}
          strokeWidth={1.75}
          dot={false}
          isAnimationActive={false}
        />
      </AreaChart>
    </ChartContainer>
  );
}

const usageConfig = {
  apiRuns: { label: "API runs", color: "var(--chart-1)" },
  browserRuns: { label: "Browser runs", color: "var(--chart-2)" },
} satisfies ChartConfig;

export const usageLegend = [
  { label: "API runs", color: "var(--chart-1)" },
  { label: "Browser runs", color: "var(--chart-2)" },
];

/** Runs per day by kind, for billing; neither series is a status, so they take the categorical palette. */
export function UsageChart({
  days,
  className,
}: {
  days: Pick<Schemas["UsageDay"], "day" | "apiRuns" | "browserRuns">[];
  className?: string;
}) {
  return (
    <ChartContainer config={usageConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
      <BarChart data={days} margin={{ top: 4, left: 0, right: 0, bottom: 0 }} barCategoryGap="20%">
        {grid}
        <XAxis
          dataKey="day"
          tickLine={false}
          axisLine={false}
          minTickGap={48}
          tickFormatter={(d: string) => calendarDay(d)}
        />
        <YAxis
          tickLine={false}
          axisLine={false}
          width={40}
          {...countAxis(Math.max(0, ...days.map((day) => day.apiRuns + day.browserRuns)))}
        />
        <ChartTooltip cursor={{ fill: "var(--muted)" }} content={<ChartTooltipContent />} />
        <Bar dataKey="apiRuns" stackId="runs" fill="var(--color-apiRuns)" maxBarSize={16} isAnimationActive={false} />
        <Bar
          dataKey="browserRuns"
          stackId="runs"
          fill="var(--color-browserRuns)"
          radius={[2, 2, 0, 0]}
          maxBarSize={16}
          isAnimationActive={false}
        />
      </BarChart>
    </ChartContainer>
  );
}

const testDurationConfig = {
  durationMs: { label: "Duration", color: "var(--chart-1)" },
} satisfies ChartConfig;

export const testDurationLegend = [
  { label: "Duration", color: "var(--chart-1)" },
  { label: "Failed", color: "var(--bad)" },
];

/** A test's duration in each of its runs, oldest first; a run where it failed is a `bad` dot. */
export function TestDurationChart({
  runs,
  className,
}: {
  runs: { at: string; durationMs: number | null; failed: boolean }[];
  className?: string;
}) {
  const max = Math.max(0, ...runs.map((run) => run.durationMs ?? 0));
  return (
    <ChartContainer config={testDurationConfig} className={cn("aspect-auto h-44 w-full", focusable, className)}>
      <LineChart data={runs} margin={{ top: 8, left: 0, right: 8, bottom: 0 }}>
        {grid}
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={axis(true)} minTickGap={48} />
        <YAxis tickLine={false} axisLine={false} width={52} {...durationAxis(max)} />
        <ChartTooltip
          cursor={{ stroke: "var(--border-strong)" }}
          content={
            <ChartTooltipContent
              labelFormatter={tooltipTime}
              formatter={(value) => (
                <span className="flex w-full justify-between gap-4">
                  <span className="text-muted-foreground">Duration</span>
                  <span className="font-mono tabular-nums">{ms(Number(value))}</span>
                </span>
              )}
            />
          }
        />
        <Line
          dataKey="durationMs"
          type="monotone"
          stroke="var(--color-durationMs)"
          strokeWidth={1.5}
          connectNulls
          isAnimationActive={false}
          dot={(props: { cx?: number; cy?: number; index?: number; payload?: { failed: boolean } }) => (
            <circle
              key={props.index}
              cx={props.cx}
              cy={props.cy}
              r={props.payload?.failed ? 3 : 2}
              fill={props.payload?.failed ? "var(--bad)" : "var(--color-durationMs)"}
              stroke="none"
            />
          )}
        />
      </LineChart>
    </ChartContainer>
  );
}

/** A trend with no axes, for latency or volume beside a number. */
export function Sparkline({
  values,
  width = 96,
  height = 24,
  className,
}: {
  values: (number | null | undefined)[];
  width?: number;
  height?: number;
  className?: string;
}) {
  const points = values.map((v) => v ?? null);
  const known = points.filter((v): v is number => v !== null);
  if (known.length < 2) return null;
  const max = Math.max(...known);
  const min = Math.min(...known);
  const span = max - min || 1;
  const path = points
    .map((v, i) => {
      if (v === null) return "";
      const x = (i / (points.length - 1)) * width;
      const y = height - 2 - ((v - min) / span) * (height - 4);
      return `${i && points[i - 1] !== null ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join("");
  return (
    <svg width={width} height={height} className={cn("block overflow-visible text-faint", className)} aria-hidden>
      <path d={path} fill="none" stroke="currentColor" strokeWidth={1.25} strokeLinejoin="round" />
    </svg>
  );
}

/** A day's uptime; `notes` name what happened that day, such as the status reports that touched it. */
export type Day = { day: string; uptime?: number | null; incidents?: number; notes?: string[] };

/** Daily uptime as a tone: discrete steps, so colour-blind readers can tell them apart by tooltip and summary. */
export function dayTone(uptime: number | null | undefined): "ok" | "warn" | "bad" | "none" {
  if (uptime == null) return "none";
  if (uptime >= 99.9) return "ok";
  if (uptime >= 95) return "warn";
  return "bad";
}

const BAR = { ok: "bg-uptime-ok", warn: "bg-warn", bad: "bg-bad", none: "bg-uptime-none" } as const;
const DAY_LABEL = { ok: "Operational", warn: "Partial outage", bad: "Outage", none: "No data" } as const;

/** One bar per day; the newest on the right. */
export function UptimeBars({
  days,
  size = "default",
  className,
}: {
  days: Day[];
  size?: "default" | "compact";
  className?: string;
}) {
  const known = days.filter((d) => d.uptime != null);
  const failing = known.filter((d) => dayTone(d.uptime) !== "ok").length;
  const average = known.length ? known.reduce((sum, d) => sum + (d.uptime ?? 0), 0) / known.length : null;
  const summary = `${average == null ? "No data" : `${percent(average)} uptime`} over ${days.length} days${
    failing ? `, ${failing} ${failing === 1 ? "day" : "days"} with failures` : ""
  }`;
  return (
    <div
      role="img"
      aria-label={summary}
      className={cn("flex w-full items-stretch gap-[2px]", size === "compact" ? "h-4" : "h-8", className)}
    >
      {days.map((d) => {
        const tone = dayTone(d.uptime);
        return (
          <Tooltip key={d.day}>
            <TooltipTrigger asChild>
              <span className={cn("min-w-0 flex-1 rounded-[2px] transition-opacity hover:opacity-80", BAR[tone])} />
            </TooltipTrigger>
            <TooltipContent side="top">
              <div className="font-medium">{calendarDay(d.day, { year: true })}</div>
              <div className="tabular-nums">
                {DAY_LABEL[tone]}
                {d.uptime != null && `, ${percent(d.uptime)}`}
                {d.incidents ? `, ${d.incidents} ${d.incidents === 1 ? "incident" : "incidents"}` : ""}
              </div>
              {d.notes?.map((note) => (
                <div key={note} className="max-w-64 truncate">
                  {note}
                </div>
              ))}
            </TooltipContent>
          </Tooltip>
        );
      })}
    </div>
  );
}
