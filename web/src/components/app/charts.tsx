import { Bar, BarChart, CartesianGrid, Line, LineChart, ReferenceLine, XAxis, YAxis } from "recharts";
import type { Schemas } from "#/api/client";
import { cn } from "cn";
import { ChartContainer, ChartTooltip, ChartTooltipContent } from "#/components/ui/chart";
import type { ChartConfig } from "#/components/ui/chart";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { count, ms, percent, when } from "#/lib/format";

type Point = Schemas["Point"];

const tick = (daily: boolean) => (iso: string) => {
  const date = new Date(iso);
  return daily
    ? date.toLocaleDateString("en", { month: "short", day: "numeric" })
    : date.toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", hour12: false });
};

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
      if (intervals <= 4) return Array.from({ length: intervals + 1 }, (_, i) => i * step);
    }
  }
}

/** One unit per axis, seconds once the largest value reaches one, with as many decimals as the step needs. */
function durationAxis(max: number) {
  const ticks = niceTicks(max);
  const top = ticks[ticks.length - 1];
  const step = ticks[1];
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
    domain: [0, ticks[ticks.length - 1]] as [number, number],
    tickFormatter: (value: number) => (value >= 10_000 ? compact.format(value) : count(value)),
    interval: 0 as const,
  };
}

const tooltipTime = (value: unknown) => when(String(value));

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

export const runsLegend = [
  { label: "Passed", color: "var(--uptime-ok)" },
  { label: "Degraded", color: "var(--warn)" },
  { label: "Failed", color: "var(--bad)" },
];

/** Runs per bucket, stacked by outcome. */
export function RunsChart({
  series,
  daily = false,
  className,
}: {
  series: Point[];
  daily?: boolean;
  className?: string;
}) {
  const data = series.map((point) => ({
    at: point.at,
    passed: point.runs - point.failures - point.degraded,
    degraded: point.degraded,
    failures: point.failures,
  }));
  const max = Math.max(0, ...series.map((point) => point.runs));
  return (
    <ChartContainer config={runsConfig} className={cn("aspect-auto h-44 w-full", focusable, className)}>
      <BarChart data={data} margin={{ top: 4, left: 0, right: 0, bottom: 0 }} barCategoryGap="20%">
        {grid}
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(daily)} minTickGap={48} />
        <YAxis tickLine={false} axisLine={false} width={40} {...countAxis(max)} />
        <ChartTooltip
          cursor={{ fill: "var(--muted)" }}
          content={<ChartTooltipContent labelFormatter={tooltipTime} />}
        />
        <Bar dataKey="passed" stackId="runs" fill="var(--color-passed)" maxBarSize={12} isAnimationActive={false} />
        <Bar dataKey="degraded" stackId="runs" fill="var(--color-degraded)" maxBarSize={12} isAnimationActive={false} />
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
  );
}

const latencyConfig = {
  p50Ms: { label: "p50", color: "var(--chart-1)" },
  p95Ms: { label: "p95", color: "var(--chart-1)" },
} satisfies ChartConfig;

export function latencyLegend(budget?: number | null) {
  return [
    { label: "p50", color: "var(--chart-1)" },
    { label: "p95", color: "var(--chart-1)", dashed: true },
    ...(budget ? [{ label: `Degraded above ${ms(budget)}`, color: "var(--warn)", dashed: true }] : []),
  ];
}

/** Median and p95 response time per bucket; p95 dashed in the same hue. */
export function LatencyChart({
  series,
  daily = false,
  budget,
  className,
}: {
  series: Point[];
  daily?: boolean;
  /** Degraded threshold, drawn as a reference line. */
  budget?: number | null;
  className?: string;
}) {
  const max = Math.max(budget ?? 0, ...series.map((point) => point.p95Ms ?? 0));
  return (
    <ChartContainer config={latencyConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
      <LineChart data={series} margin={{ top: 4, left: 0, right: 4, bottom: 0 }}>
        {grid}
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(daily)} minTickGap={48} />
        <YAxis tickLine={false} axisLine={false} width={52} {...durationAxis(max)} />
        {budget ? <ReferenceLine y={budget} stroke="var(--warn)" strokeDasharray="4 3" /> : null}
        <ChartTooltip
          cursor={{ stroke: "var(--border-strong)" }}
          content={
            <ChartTooltipContent
              labelFormatter={tooltipTime}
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
  );
}

const vitalsConfig = {
  lcpMs: { label: "LCP", color: "var(--chart-1)" },
  fcpMs: { label: "FCP", color: "var(--chart-2)" },
} satisfies ChartConfig;

export const vitalsLegend = [
  { label: "LCP", color: "var(--chart-1)" },
  { label: "FCP", color: "var(--chart-2)" },
  { label: "LCP target 2.5 s", color: "var(--warn)", dashed: true },
];

/** Paint timings per run, with the "good" LCP threshold drawn in. */
export function VitalsChart({ points, className }: { points: Schemas["VitalsPoint"][]; className?: string }) {
  const data = points.map((point) => ({ at: point.at, lcpMs: point.vitals.lcpMs, fcpMs: point.vitals.fcpMs }));
  const max = Math.max(2500, ...data.map((point) => point.lcpMs ?? 0));
  return (
    <ChartContainer config={vitalsConfig} className={cn("aspect-auto h-52 w-full", focusable, className)}>
      <LineChart data={data} margin={{ top: 4, left: 0, right: 4, bottom: 0 }}>
        {grid}
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(false)} minTickGap={48} />
        <YAxis tickLine={false} axisLine={false} width={52} {...durationAxis(max)} />
        <ReferenceLine y={2500} stroke="var(--warn)" strokeDasharray="4 3" />
        <ChartTooltip
          content={
            <ChartTooltipContent
              labelFormatter={tooltipTime}
              formatter={(value, name) => (
                <span className="flex w-full justify-between gap-4">
                  <span className="text-muted-foreground">
                    {vitalsConfig[name as keyof typeof vitalsConfig]?.label}
                  </span>
                  <span className="font-mono tabular-nums">{ms(Number(value))}</span>
                </span>
              )}
            />
          }
        />
        <Line
          dataKey="lcpMs"
          type="monotone"
          stroke="var(--color-lcpMs)"
          dot={false}
          strokeWidth={1.5}
          isAnimationActive={false}
        />
        <Line
          dataKey="fcpMs"
          type="monotone"
          stroke="var(--color-fcpMs)"
          dot={false}
          strokeWidth={1.5}
          isAnimationActive={false}
        />
      </LineChart>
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
          tickFormatter={(d: string) =>
            new Date(`${d}T00:00:00`).toLocaleDateString("en", { month: "short", day: "numeric" })
          }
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
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(true)} minTickGap={48} />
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
              <div className="font-medium">
                {new Date(`${d.day}T00:00:00`).toLocaleDateString("en", {
                  month: "short",
                  day: "numeric",
                  year: "numeric",
                })}
              </div>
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
