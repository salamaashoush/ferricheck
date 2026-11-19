import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { anthropicKeyQuery, billingQuery, keys, orgQuery, plansQuery, usageQuery } from "#/api/queries";
import { BillingNotice, BrowserMinutes, PlanComparison, endsOn, usageLine } from "#/components/app/billing";
import type { BillingSummary } from "#/components/app/billing";
import { ConfirmDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader, Section } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Meter } from "#/components/app/usage";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { count, interval } from "#/lib/format";
import { amount, basePrice, everyRun, money } from "#/lib/plans";
import type { PlanCatalogue, PlanEntry } from "#/lib/plans";

export const Route = createFileRoute("/_app/$org/settings/billing")({
  validateSearch: z.object({ billing: z.enum(["success"]).optional() }),
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(usageQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(billingQuery(params.org)),
      context.queryClient.ensureQueryData(plansQuery),
    ]),
  staticData: { crumb: "Billing" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Billing,
});

type Plan = Schemas["Plan"];

const STATUS: Record<string, string> = {
  trialing: "Trial",
  active: "Active",
  past_due: "Payment due",
};

/** Everything an owner can do to the subscription, each refreshing what the page reads. */
function useBilling(org: string) {
  const invalidates = [keys.org(org)];
  const leave = { onSuccess: (redirect: Schemas["Redirect"]) => window.location.assign(redirect.url) };
  const path = { params: { path: { org } } };
  return {
    checkout: useAction(
      (plan: Plan) => unwrap(api.POST("/api/v1/orgs/{org}/billing/checkout", { ...path, body: { plan } })),
      leave,
    ),
    portal: useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/billing/portal", path)), leave),
    change: useAction(
      (plan: Plan) => unwrap(api.POST("/api/v1/orgs/{org}/billing/plan", { ...path, body: { plan } })),
      { invalidates, success: (summary) => `Now on the ${planName(summary.plan)} plan` },
    ),
    cancel: useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/billing/cancel", path)), {
      invalidates,
      success: (summary) => `The subscription ends on ${endsOn(summary.cancelAt ?? summary.periodEnd)}`,
    }),
    resume: useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/billing/resume", path)), {
      invalidates,
      success: "The subscription continues",
    }),
    endTrial: useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/billing/end-trial", path)), {
      invalidates,
      success: "The subscription has started",
    }),
  };
}

const planName = (plan: Plan) => plan.charAt(0).toUpperCase() + plan.slice(1);

function describe(billing: BillingSummary, plan: PlanEntry | undefined): string {
  if (!billing.billingConfigured) return "Billing is not set up on this server. Its operator assigns plans.";
  if (billing.source === "operator") return "This plan was arranged with the server's operator.";
  const usage = plan && usageLine(plan);
  if (billing.source === "default")
    return `Every kind of check, incidents, on-call and status pages${usage ? `, with ${usage} on ferricheck's locations` : ""}.`;
  const price = plan && basePrice(plan);
  if (billing.status === "trialing" && billing.trialEnd)
    return `Free until ${endsOn(billing.trialEnd)}, then ${price}${usage ? `: ${usage}` : ""}.`;
  return `${price}${usage ? `: ${usage}` : ""}. The current period ends on ${endsOn(billing.periodEnd)}.`;
}

function CurrentPlan({
  billing,
  plan,
  owner,
  actions,
}: {
  billing: BillingSummary;
  plan: PlanEntry | undefined;
  owner: boolean;
  actions: ReturnType<typeof useBilling>;
}) {
  const subscribed = billing.source === "subscription";
  const busy = Object.values(actions).some((action) => action.isPending);
  return (
    <SettingsCard
      title={
        <span className="flex flex-wrap items-center gap-2">
          {planName(billing.plan)} plan
          {subscribed && billing.status && STATUS[billing.status] && (
            <StatusBadge
              status={STATUS[billing.status]!}
              tone={billing.status === "past_due" ? "warn" : billing.status === "trialing" ? "info" : "ok"}
            />
          )}
        </span>
      }
      description={describe(billing, plan)}
      hint={
        !billing.billingConfigured
          ? undefined
          : owner
            ? "Payments, invoices and receipts are handled by Stripe."
            : "Only owners can change the plan."
      }
      actions={
        owner &&
        billing.billingConfigured && (
          <>
            {subscribed && billing.status === "trialing" && (
              <ConfirmDialog
                title="Start the subscription now?"
                description="The trial ends and the first invoice is charged to the payment method on file. Browser minutes beyond the included ones are then billed rather than refused."
                action="Start subscription"
                destructive={false}
                onConfirm={() => actions.endTrial.mutateAsync(undefined)}
              >
                <Button variant="outline" size="sm" disabled={busy}>
                  End trial now
                </Button>
              </ConfirmDialog>
            )}
            {subscribed &&
              (billing.cancelAt ? (
                <Button variant="outline" size="sm" disabled={busy} onClick={() => actions.resume.mutate(undefined)}>
                  Keep subscription
                </Button>
              ) : (
                <ConfirmDialog
                  title="Cancel the subscription?"
                  description={`The ${planName(billing.plan)} plan stays until ${endsOn(billing.periodEnd)}, and the organization then moves to Free. Checks, members and sessions above Free's limits keep running until they are next edited.`}
                  action="Cancel subscription"
                  cancelLabel="Keep it"
                  onConfirm={() => actions.cancel.mutateAsync(undefined)}
                >
                  <Button variant="outline" size="sm" disabled={busy}>
                    Cancel subscription
                  </Button>
                </ConfirmDialog>
              ))}
            {billing.hasBillingAccount && (
              <Button variant="outline" size="sm" disabled={busy} onClick={() => actions.portal.mutate(undefined)}>
                Invoices and payment method
              </Button>
            )}
          </>
        )
      }
    />
  );
}

/** The agent's model cost this period against the plan's credit, and what past it is billed. */
function AgentCredit({ billing, plan }: { billing: BillingSummary; plan: PlanEntry | undefined }) {
  const agent = billing.agent;
  if (agent.creditCents === 0) return null;
  const perCent = plan?.price?.agentPerCent;
  const description = agent.billed
    ? `The agent's model cost at Anthropic's list prices, against the plan's credit. Past the credit it carries on, billed at ${perCent ? amount(Number(perCent) * 100, plan?.price?.currency ?? "usd") : "the agent's price"} for each dollar of model cost.`
    : "The agent's model cost at Anthropic's list prices, against the plan's credit. The credit renews with each billing period.";
  return (
    <SettingsCard title="Agent credit" description={description}>
      <Meter
        label="Agent credit used this period"
        used={Math.min(agent.spentMicros, agent.creditCents * 10_000) / 10_000}
        limit={agent.creditCents}
        format={(cents) => money(Math.round(cents), "usd")}
      />
      {agent.billedMicros > 0 && (
        <p className="text-muted-foreground">
          {money(Math.round(agent.billedMicros / 10_000), "usd")} of model cost past the credit this period.
        </p>
      )}
    </SettingsCard>
  );
}

/** The organization's own Anthropic key: write-only, shown by its last four characters. */
function AnthropicKey({ org }: { org: string }) {
  const stored = useSuspenseQuery(anthropicKeyQuery(org)).data;
  const [key, setKey] = useState("");
  const invalidates = [keys.org(org)];
  const save = useAction(
    () => unwrap(api.PUT("/api/v1/orgs/{org}/anthropic-key", { params: { path: { org } }, body: { key: key.trim() } })),
    { invalidates, success: "Anthropic key saved", onSuccess: () => setKey(""), inline: true },
  );
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/anthropic-key", { params: { path: { org } } })),
    {
      invalidates,
      success: "Anthropic key removed",
    },
  );
  return (
    <SettingsCard
      title="Anthropic API key"
      description="With the organization's own key, failure explanations and the agent call Anthropic with it: Anthropic bills the organization directly, and nothing counts against the plan."
      hint="The key is stored encrypted and never shown again."
      save={{
        dirty: key.trim() !== "",
        pending: save.isPending,
        onSave: () => save.mutate(undefined),
        label: stored.set ? "Replace key" : "Save key",
      }}
      error={save.error}
      errorTitle="Key not saved"
      actions={
        stored.set && (
          <ConfirmDialog
            title="Remove the Anthropic key?"
            description="Explanations and the agent go back to ferricheck's key, within the plan's explanations and agent credit."
            action="Remove key"
            onConfirm={() => remove.mutateAsync(undefined)}
          >
            <Button variant="outline">Remove key</Button>
          </ConfirmDialog>
        )
      }
    >
      <Field>
        <FieldLabel htmlFor="anthropic-key">{stored.set ? "Replace the key" : "Key"}</FieldLabel>
        <Input
          id="anthropic-key"
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder={stored.set ? `sk-ant-…${stored.hint ?? ""}` : "sk-ant-…"}
          className="max-w-md font-mono"
          value={key}
          onChange={(event) => setKey(event.target.value)}
        />
        {stored.set && stored.setAt && (
          <FieldDescription>
            A key ending in {stored.hint} has been in use since {endsOn(stored.setAt)}.
          </FieldDescription>
        )}
      </Field>
    </SettingsCard>
  );
}

function SpendLimit({ org, billing, owner }: { org: string; billing: BillingSummary; owner: boolean }) {
  const currency = billing.projected?.currency ?? "usd";
  const saved = billing.spendLimitMinor == null ? "" : String(billing.spendLimitMinor / 100);
  const { draft, update, dirty, commit } = useDraft({ limit: saved });
  const save = useAction(
    (limit: string) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/billing/spend-limit", {
          params: { path: { org } },
          body: { limitMinor: limit.trim() === "" ? null : Math.round(Number(limit) * 100) },
        }),
      ),
    {
      success: (summary) =>
        summary.spendLimitMinor == null
          ? "Spend limit removed"
          : `Spend limit set to ${amount(summary.spendLimitMinor, currency)}`,
      invalidates: [keys.org(org)],
      onSuccess: (summary) =>
        commit({ limit: summary.spendLimitMinor == null ? "" : String(summary.spendLimitMinor / 100) }),
      inline: true,
    },
  );
  const valid = draft.limit.trim() === "" || (Number.isFinite(Number(draft.limit)) && Number(draft.limit) >= 0);
  return (
    <SettingsCard
      title="Spend limit"
      description="The most that browser minutes beyond the included ones and the agent beyond its credit may cost together in one period. When usage reaches it, browser work on ferricheck's locations and the agent wait for the next period; every other check keeps running."
      hint={owner ? "Leave empty for no limit." : "Only owners can change the limit."}
      readOnly={!owner}
      save={{ dirty: dirty && valid, pending: save.isPending, onSave: () => save.mutate(draft.limit) }}
      error={save.error}
      errorTitle="Spend limit not saved"
    >
      <Field>
        <FieldLabel htmlFor="spend-limit">Limit a period, in {currency.toUpperCase()}</FieldLabel>
        <Input
          id="spend-limit"
          type="number"
          inputMode="decimal"
          min={0}
          step="0.01"
          placeholder="No limit"
          className="w-40"
          value={draft.limit}
          onChange={(event) => update({ limit: event.target.value })}
          aria-invalid={!valid}
        />
        <FieldDescription>
          {billing.projected
            ? `Usage beyond what the plan includes has cost ${amount(billing.projected.overageMinor + billing.projected.agentMinor, currency)} so far this period.`
            : "Counted from the start of each billing period."}
        </FieldDescription>
      </Field>
    </SettingsCard>
  );
}

function PlanAction({
  plan,
  billing,
  catalogue,
  actions,
}: {
  plan: PlanEntry;
  billing: BillingSummary;
  catalogue: PlanCatalogue;
  actions: ReturnType<typeof useBilling>;
}) {
  const [confirming, setConfirming] = useState(false);
  const busy = Object.values(actions).some((action) => action.isPending);
  const subscribed = billing.source === "subscription";
  if (billing.source === "operator") return null;
  if (plan.id === billing.plan) return null;
  if (plan.assigned)
    return catalogue.contact ? (
      <Button variant="outline" size="sm" className="w-full" asChild>
        <a href={catalogue.contact}>Talk to us</a>
      </Button>
    ) : null;
  if (!plan.price) {
    if (!subscribed || billing.cancelAt) return null;
    return (
      <ConfirmDialog
        title="Move to Free?"
        description={`The subscription ends on ${endsOn(billing.periodEnd)} and the organization then moves to Free. Checks, members and sessions above Free's limits keep running until they are next edited.`}
        action="Cancel subscription"
        cancelLabel="Keep it"
        onConfirm={() => actions.cancel.mutateAsync(undefined)}
      >
        <Button variant="outline" size="sm" className="w-full" disabled={busy}>
          Move to Free
        </Button>
      </ConfirmDialog>
    );
  }
  if (!subscribed) {
    const trial = !billing.hasBillingAccount && catalogue.trialDays > 0;
    return (
      <Button size="sm" className="w-full" disabled={busy} onClick={() => actions.checkout.mutate(plan.id)}>
        {trial ? `Start ${catalogue.trialDays}-day trial` : `Subscribe to ${plan.name}`}
      </Button>
    );
  }
  return (
    <ConfirmDialog
      open={confirming}
      onOpenChange={setConfirming}
      title={`Switch to ${plan.name}?`}
      description={`The plan changes now. Stripe prorates the price for the rest of the period, and browser minutes already used are billed at the plan they were used on. Anything above ${plan.name}'s limits keeps running until it is next edited.`}
      action={`Switch to ${plan.name}`}
      destructive={false}
      onConfirm={() => actions.change.mutateAsync(plan.id)}
    >
      <Button variant="outline" size="sm" className="w-full" disabled={busy}>
        Switch to {plan.name}
      </Button>
    </ConfirmDialog>
  );
}

function Billing() {
  const { org } = Route.useParams();
  const { billing: returned } = Route.useSearch();
  const { data: usage } = useSuspenseQuery(usageQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: billing } = useSuspenseQuery(billingQuery(org));
  const { data: catalogue } = useSuspenseQuery(plansQuery);
  const actions = useBilling(org);
  const owner = organization.can.includes("billing.manage");
  const plan = catalogue.plans.find((entry) => entry.id === billing.plan);
  const limits = usage.limits;
  return (
    <>
      <PageHeader
        title="Billing"
        meta={[`${planName(billing.plan)} plan`]}
        description={
          <>
            The organization's plan, what it has used of it this period and what the plans include. Usage by project and
            by kind of work is in{" "}
            <Link to="/$org/usage" params={{ org }} className="text-link hover:underline">
              Usage
            </Link>
            .
          </>
        }
      />
      {returned === "success" && billing.source !== "subscription" && (
        <InlineAlert title="Thanks. The plan updates as soon as Stripe confirms the checkout." />
      )}
      <BillingNotice
        billing={billing}
        action={
          owner && billing.pastDueSince && !billing.blocked ? (
            <Button variant="outline" size="sm" onClick={() => actions.portal.mutate(undefined)}>
              Update payment method
            </Button>
          ) : owner && billing.cancelAt && !billing.blocked ? (
            <Button variant="outline" size="sm" onClick={() => actions.resume.mutate(undefined)}>
              Keep subscription
            </Button>
          ) : undefined
        }
      />
      <CurrentPlan billing={billing} plan={plan} owner={owner} actions={actions} />
      {billing.usage.includedSeconds != null && (
        <SettingsCard
          title="Browser minutes"
          description="The time browser checks, performance and accessibility checks, suites and sessions hold a browser on ferricheck's locations, counted to the second. Work on your own runners is never metered."
        >
          <BrowserMinutes billing={billing} />
        </SettingsCard>
      )}
      <AgentCredit billing={billing} plan={plan} />
      {billing.source === "subscription" && <SpendLimit org={org} billing={billing} owner={owner} />}
      {owner && <AnthropicKey org={org} />}
      <SettingsCard
        title="Limits"
        description={`Checks run at most ${interval(limits.minIntervalSeconds)} (browser checks ${interval(
          limits.minBrowserIntervalSeconds,
        )}), from up to ${limits.maxLocationsPerCheck === 1 ? "one location" : `${limits.maxLocationsPerCheck} locations`} each. Run history is kept ${count(limits.retentionDays)} days, ${everyRun(limits)}. The plan explains ${count(limits.aiMonthlyCalls)} failures with AI a month and gives the agent ${money(limits.agentMonthlyCents, "usd")} of credit.`}
      >
        <Meter label="Checks" used={usage.checks} limit={limits.maxChecks} />
        <Meter label="Browser checks" used={usage.browserChecks} limit={limits.maxBrowserChecks} />
        <Meter label="Members" used={usage.members} limit={limits.maxMembers} />
      </SettingsCard>
      <Section
        id="plans"
        title="Plans"
        description="A change of plan applies to new and edited checks. Checks, members and sessions above a smaller plan's limits keep running until they are next edited."
      >
        <PlanComparison
          catalogue={catalogue}
          current={billing.plan}
          action={
            owner && billing.billingConfigured
              ? (entry) => <PlanAction plan={entry} billing={billing} catalogue={catalogue} actions={actions} />
              : undefined
          }
        />
      </Section>
    </>
  );
}
