import { Area, AreaChart, Bar, BarChart, CartesianGrid, Line, LineChart, ReferenceLine, XAxis, YAxis } from "recharts";
import type { Schemas } from "#/api/client";
import { ChartContainer, ChartTooltip, ChartTooltipContent } from "#/components/ui/chart";
import type { ChartConfig } from "#/components/ui/chart";
import { ms } from "#/lib/format";

type Point = Schemas["Point"];

const tick = (daily: boolean) => (iso: string) => {
  const date = new Date(iso);
  return daily
    ? date.toLocaleDateString("en", { month: "short", day: "numeric" })
    : date.toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit" });
};

const runsConfig = {
  passed: { label: "Passed", color: "var(--success)" },
  degraded: { label: "Degraded", color: "var(--warning)" },
  failures: { label: "Failed", color: "var(--destructive)" },
} satisfies ChartConfig;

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
  return (
    <ChartContainer config={runsConfig} className={className ?? "h-48 w-full"}>
      <BarChart data={data} margin={{ left: 0, right: 0 }}>
        <CartesianGrid vertical={false} />
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(daily)} minTickGap={32} />
        <YAxis tickLine={false} axisLine={false} width={32} allowDecimals={false} />
        <ChartTooltip
          content={<ChartTooltipContent labelFormatter={(value) => new Date(String(value)).toLocaleString()} />}
        />
        <Bar dataKey="passed" stackId="runs" fill="var(--color-passed)" radius={[0, 0, 0, 0]} />
        <Bar dataKey="degraded" stackId="runs" fill="var(--color-degraded)" />
        <Bar dataKey="failures" stackId="runs" fill="var(--color-failures)" radius={[3, 3, 0, 0]} />
      </BarChart>
    </ChartContainer>
  );
}

const latencyConfig = {
  p50Ms: { label: "p50", color: "var(--chart-2)" },
  p95Ms: { label: "p95", color: "var(--chart-1)" },
} satisfies ChartConfig;

/** Median and p95 response time per bucket. */
export function LatencyChart({
  series,
  daily = false,
  className,
}: {
  series: Point[];
  daily?: boolean;
  className?: string;
}) {
  return (
    <ChartContainer config={latencyConfig} className={className ?? "h-48 w-full"}>
      <AreaChart data={series} margin={{ left: 0, right: 0 }}>
        <CartesianGrid vertical={false} />
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(daily)} minTickGap={32} />
        <YAxis tickLine={false} axisLine={false} width={56} tickFormatter={(value: number) => ms(value)} />
        <ChartTooltip
          content={
            <ChartTooltipContent
              labelFormatter={(value) => new Date(String(value)).toLocaleString()}
              formatter={(value, name) =>
                `${latencyConfig[name as keyof typeof latencyConfig]?.label ?? name} ${ms(Number(value))}`
              }
            />
          }
        />
        <Area
          dataKey="p95Ms"
          type="monotone"
          stroke="var(--color-p95Ms)"
          fill="var(--color-p95Ms)"
          fillOpacity={0.12}
        />
        <Area dataKey="p50Ms" type="monotone" stroke="var(--color-p50Ms)" fill="var(--color-p50Ms)" fillOpacity={0.2} />
      </AreaChart>
    </ChartContainer>
  );
}

const vitalsConfig = {
  lcpMs: { label: "LCP", color: "var(--chart-1)" },
  fcpMs: { label: "FCP", color: "var(--chart-2)" },
} satisfies ChartConfig;

/** Paint timings per run, with the "good" LCP threshold drawn in. */
export function VitalsChart({ points, className }: { points: Schemas["VitalsPoint"][]; className?: string }) {
  const data = points.map((point) => ({ at: point.at, lcpMs: point.vitals.lcpMs, fcpMs: point.vitals.fcpMs }));
  return (
    <ChartContainer config={vitalsConfig} className={className ?? "h-48 w-full"}>
      <LineChart data={data} margin={{ left: 0, right: 0 }}>
        <CartesianGrid vertical={false} />
        <XAxis dataKey="at" tickLine={false} axisLine={false} tickFormatter={tick(false)} minTickGap={32} />
        <YAxis tickLine={false} axisLine={false} width={56} tickFormatter={(value: number) => ms(value)} />
        <ReferenceLine y={2500} stroke="var(--warning)" strokeDasharray="4 4" />
        <ChartTooltip
          content={
            <ChartTooltipContent
              labelFormatter={(value) => new Date(String(value)).toLocaleString()}
              formatter={(value, name) =>
                `${vitalsConfig[name as keyof typeof vitalsConfig]?.label ?? name} ${ms(Number(value))}`
              }
            />
          }
        />
        <Line dataKey="lcpMs" type="monotone" stroke="var(--color-lcpMs)" dot={false} strokeWidth={2} />
        <Line dataKey="fcpMs" type="monotone" stroke="var(--color-fcpMs)" dot={false} strokeWidth={2} />
      </LineChart>
    </ChartContainer>
  );
}
