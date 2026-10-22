import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { useSuspenseQuery } from "@tanstack/react-query";
import { cn } from "cn";
import { meteredUsageQuery, usageQuery } from "#/api/queries";
import { ChartLegend, UsageChart, usageLegend } from "#/components/app/charts";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { statusLabel } from "#/components/app/status";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { count, interval } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/usage")({
  validateSearch: z.object({ billing: z.enum(["success"]).optional() }),
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(usageQuery(params.org)),
      context.queryClient.ensureQueryData(meteredUsageQuery(params.org)),
    ]),
  staticData: { crumb: "Usage" },
  head: () => ({ meta: [{ title: "Usage · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Usage,
});

function Meter({ label, used, limit }: { label: string; used: number; limit: number }) {
  const share = Math.min(used / Math.max(limit, 1), 1);
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex justify-between">
        <span>{label}</span>
        <span className={cn("tabular-nums", share >= 1 ? "text-bad-foreground" : "text-muted-foreground")}>
          {count(used)} of {count(limit)}
        </span>
      </div>
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={limit}
        aria-valuenow={used}
        className="h-1.5 overflow-hidden rounded-full bg-muted"
      >
        <div
          className={cn("h-full rounded-full", share >= 1 ? "bg-bad" : share >= 0.8 ? "bg-warn" : "bg-primary")}
          style={{ width: `${share * 100}%` }}
        />
      </div>
    </div>
  );
}

function Billing({ org, usage }: { org: string; usage: Schemas["Usage"] }) {
  const { role } = Route.useRouteContext();
  const { billing } = Route.useSearch();
  const go = useAction(
    (target: "checkout" | "portal") =>
      unwrap(
        target === "checkout"
          ? api.POST("/api/v1/orgs/{org}/billing/checkout", { params: { path: { org } } })
          : api.POST("/api/v1/orgs/{org}/billing/portal", { params: { path: { org } } }),
      ),
    { onSuccess: (redirect) => window.location.assign(redirect.url) },
  );
  if (!usage.billingConfigured) return null;
  const owner = role === "owner";
  return (
    <FormSection
      title={`${statusLabel(usage.plan)} plan`}
      description={
        billing === "success"
          ? "Thanks. Your plan updates as soon as the payment is confirmed."
          : usage.billingStatus
            ? `Subscription ${usage.billingStatus.replace("_", " ")}.`
            : "Team raises every limit: 200 checks, 50 browser checks, 30-second intervals, 6 locations per check and 90 days of history."
      }
      actions={
        owner && (
          <>
            {usage.hasBillingAccount && (
              <Button variant="outline" size="sm" onClick={() => go.mutate("portal")} disabled={go.isPending}>
                Manage billing
              </Button>
            )}
            {usage.plan === "free" && (
              <Button size="sm" onClick={() => go.mutate("checkout")} disabled={go.isPending}>
                Upgrade to Team
              </Button>
            )}
          </>
        )
      }
    >
      <p className="text-muted-foreground">
        {owner ? "Billing is managed by Stripe." : "Only owners can change the plan."}
      </p>
    </FormSection>
  );
}

/** Worker time, to the minute: what ferricheck's pools bill by. */
function workerTime(seconds: number) {
  const minutes = Math.round(seconds / 60);
  if (minutes < 120) return `${count(minutes)} min`;
  return `${count(Math.round(minutes / 6) / 10)} h`;
}

const KINDS: Record<string, string> = {
  run: "Check runs",
  trial: "Tests",
  explore: "Drafts",
  session: "Browser sessions",
  suite: "Suite units",
};

function Metered({ org }: { org: string }) {
  const { data: metered } = useSuspenseQuery(meteredUsageQuery(org));
  const publicKinds = metered.byKind.filter((usage) => usage.public);
  const own = metered.pools.filter((pool) => !pool.public);
  return (
    <Section
      id="metered"
      title="Metered this month"
      description={`From ${metered.from} to ${metered.to}. Work on ferricheck's locations is billed by worker time; work the platform lost and ran again is never billed.`}
    >
      <StatStrip
        items={[
          { label: "Worker time on ferricheck", value: workerTime(metered.publicWorkerSeconds) },
          { label: "Jobs on ferricheck", value: count(metered.publicJobs) },
          { label: "Runs", value: count(metered.runs) },
          { label: "Test results", value: count(metered.testResults) },
        ]}
      />
      <div className="mt-4 flex flex-col gap-4 rounded-lg border bg-card p-4">
        <Meter label="Browser sessions at once (peak)" used={metered.peakSessions} limit={metered.maxSessions} />
        <p className="text-muted-foreground">
          {count(metered.openSessions)} open now. {count(metered.platformJobs)}{" "}
          {metered.platformJobs === 1 ? "job" : "jobs"} the platform lost or could not run, not billed.
        </p>
      </div>
      {publicKinds.length > 0 && (
        <Table aria-label="Worker time by kind" className="mt-4">
          <TableHeader>
            <TableRow>
              <TableHead>Work</TableHead>
              <TableHead>Browser</TableHead>
              <TableHead className="text-right">Jobs</TableHead>
              <TableHead className="text-right">Worker time</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {publicKinds.map((usage) => (
              <TableRow key={`${usage.kind}-${usage.browser}`}>
                <TableCell>{KINDS[usage.kind] ?? usage.kind}</TableCell>
                <TableCell>{usage.browser || "None"}</TableCell>
                <TableCell className="text-right tabular-nums">{count(usage.jobs)}</TableCell>
                <TableCell className="text-right tabular-nums">{workerTime(usage.workerSeconds)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
      {own.length > 0 && (
        <Table aria-label="Your locations" className="mt-4">
          <TableHeader>
            <TableRow>
              <TableHead>Your location</TableHead>
              <TableHead className="text-right">Jobs</TableHead>
              <TableHead className="text-right">Peak at once</TableHead>
              <TableHead className="text-right">Average at once</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {own.map((pool) => (
              <TableRow key={pool.locationId}>
                <TableCell>{pool.name ?? "Deleted location"}</TableCell>
                <TableCell className="text-right tabular-nums">{count(pool.jobs)}</TableCell>
                <TableCell className="text-right tabular-nums">{count(pool.peakSlots)}</TableCell>
                <TableCell className="text-right tabular-nums">{pool.averageSlots.toFixed(2)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </Section>
  );
}

function Usage() {
  const { org } = Route.useParams();
  const { data: usage } = useSuspenseQuery(usageQuery(org));
  const total = usage.days.reduce((sum, day) => sum + day.apiRuns + day.browserRuns, 0);
  return (
    <Narrow>
      <PageHeader title="Usage" meta={[`${statusLabel(usage.plan)} plan`]} />
      <Billing org={org} usage={usage} />
      <FormSection
        title="Limits"
        description={`Checks run at most ${interval(usage.limits.minIntervalSeconds)} (browser checks ${interval(
          usage.limits.minBrowserIntervalSeconds,
        )}), from up to ${usage.limits.maxLocationsPerCheck} locations each. Runs are kept ${usage.limits.retentionDays} days.`}
      >
        <Meter label="Checks" used={usage.checks} limit={usage.limits.maxChecks} />
        <Meter label="Browser checks" used={usage.browserChecks} limit={usage.limits.maxBrowserChecks} />
        <Meter label="Members" used={usage.members} limit={usage.limits.maxMembers} />
      </FormSection>
      <Section
        id="runs"
        title="Runs, last 30 days"
        description={`${count(total)} runs`}
        actions={<ChartLegend items={usageLegend} />}
      >
        <Panel className="px-2 pt-3 pb-1">
          <UsageChart days={usage.days} />
        </Panel>
      </Section>
      <Metered org={org} />
    </Narrow>
  );
}
