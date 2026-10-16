import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Bar, BarChart, CartesianGrid, XAxis, YAxis } from "recharts";
import { usageQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { ChartContainer, ChartTooltip, ChartTooltipContent } from "#/components/ui/chart";
import type { ChartConfig } from "#/components/ui/chart";
import { Progress } from "#/components/ui/progress";
import { count, interval } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/usage")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(usageQuery(params.org)),
  head: () => ({ meta: [{ title: "Usage · ferricheck" }] }),
  component: Usage,
});

const config = {
  apiRuns: { label: "API runs", color: "var(--chart-2)" },
  browserRuns: { label: "Browser runs", color: "var(--chart-1)" },
} satisfies ChartConfig;

function Meter({ label, used, limit }: { label: string; used: number; limit: number }) {
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex justify-between text-sm">
        <span>{label}</span>
        <span className="text-muted-foreground tabular-nums">
          {count(used)} / {count(limit)}
        </span>
      </div>
      <Progress value={Math.min((used / Math.max(limit, 1)) * 100, 100)} />
    </div>
  );
}

function Usage() {
  const { org } = Route.useParams();
  const { data: usage } = useSuspenseQuery(usageQuery(org));
  const total = usage.days.reduce((sum, day) => sum + day.apiRuns + day.browserRuns, 0);
  return (
    <Page className="max-w-4xl">
      <PageHeader title="Usage" description={<span className="capitalize">{usage.plan} plan</span>} />
      <div className="flex flex-col gap-6">
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Limits</CardTitle>
            <CardDescription>
              Checks run at most {interval(usage.limits.minIntervalSeconds)} (browser checks{" "}
              {interval(usage.limits.minBrowserIntervalSeconds)}), from up to {usage.limits.maxLocationsPerCheck}{" "}
              locations each. Runs are kept {usage.limits.retentionDays} days.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            <Meter label="Checks" used={usage.checks} limit={usage.limits.maxChecks} />
            <Meter label="Browser checks" used={usage.browserChecks} limit={usage.limits.maxBrowserChecks} />
            <Meter label="Members" used={usage.members} limit={usage.limits.maxMembers} />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Runs, last 30 days</CardTitle>
            <CardDescription>{count(total)} runs</CardDescription>
          </CardHeader>
          <CardContent>
            <ChartContainer config={config} className="h-56 w-full">
              <BarChart data={usage.days}>
                <CartesianGrid vertical={false} />
                <XAxis
                  dataKey="day"
                  tickLine={false}
                  axisLine={false}
                  minTickGap={24}
                  tickFormatter={(d: string) => d.slice(5)}
                />
                <YAxis tickLine={false} axisLine={false} width={40} />
                <ChartTooltip content={<ChartTooltipContent />} />
                <Bar dataKey="apiRuns" stackId="runs" fill="var(--color-apiRuns)" />
                <Bar dataKey="browserRuns" stackId="runs" fill="var(--color-browserRuns)" radius={[3, 3, 0, 0]} />
              </BarChart>
            </ChartContainer>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
