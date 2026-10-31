import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { orgQuery, usageQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusLabel } from "#/components/app/status";
import { Meter } from "#/components/app/usage";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { interval } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/billing")({
  validateSearch: z.object({ billing: z.enum(["success"]).optional() }),
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(usageQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  staticData: { crumb: "Billing" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Billing,
});

function Plan({ org, usage }: { org: string; usage: Schemas["Usage"] }) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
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
  const owner = organization.can.includes("billing.manage");
  return (
    <SettingsCard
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
      hint={owner ? "Billing is managed by Stripe." : "Only owners can change the plan."}
    />
  );
}

function Billing() {
  const { org } = Route.useParams();
  const { data: usage } = useSuspenseQuery(usageQuery(org));
  return (
    <>
      <PageHeader
        title="Billing"
        meta={[`${statusLabel(usage.plan)} plan`]}
        description={
          <>
            The organization's plan and the limits it sets. What was used this month is in{" "}
            <Link to="/$org/usage" params={{ org }} className="text-link hover:underline">
              Usage
            </Link>
            .
          </>
        }
      />
      <Plan org={org} usage={usage} />
      <SettingsCard
        title="Limits"
        description={`Checks run at most ${interval(usage.limits.minIntervalSeconds)} (browser checks ${interval(
          usage.limits.minBrowserIntervalSeconds,
        )}), from up to ${usage.limits.maxLocationsPerCheck} locations each. Runs are kept ${usage.limits.retentionDays} days.`}
      >
        <Meter label="Checks" used={usage.checks} limit={usage.limits.maxChecks} />
        <Meter label="Browser checks" used={usage.browserChecks} limit={usage.limits.maxBrowserChecks} />
        <Meter label="Members" used={usage.members} limit={usage.limits.maxMembers} />
      </SettingsCard>
    </>
  );
}
