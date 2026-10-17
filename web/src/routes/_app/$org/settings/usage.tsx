import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { useSuspenseQuery } from "@tanstack/react-query";
import { cn } from "cn";
import { usageQuery } from "#/api/queries";
import { ChartLegend, UsageChart, usageLegend } from "#/components/app/charts";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusLabel } from "#/components/app/status";
import { count, interval } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/usage")({
  validateSearch: z.object({ billing: z.enum(["success"]).optional() }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(usageQuery(params.org)),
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
    </Narrow>
  );
}
