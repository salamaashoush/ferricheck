import { Fragment, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { InlineAlert } from "#/components/app/inline-alert";
import { Meter } from "#/components/app/usage";
import { count, when } from "#/lib/format";
import { amount, basePrice, browserMinutes, comparison, minuteRate, money } from "#/lib/plans";
import type { PlanCatalogue, PlanEntry } from "#/lib/plans";

export type BillingSummary = Schemas["BillingSummary"];

/** "Dec 14", the day a period, a trial or a refusal ends. */
export const endsOn = (iso: string) => when(iso).split(",")[0]!;

const REFUSAL: Record<Schemas["BlockReason"], { title: string; why: (until: string) => string }> = {
  allowance: {
    title: "This month's browser minutes are used up",
    why: (until) =>
      `Browser checks, suites and sessions on ferricheck's locations wait until ${until}. Every other check keeps running, and so does browser work on your own runners.`,
  },
  trial_allowance: {
    title: "The trial's browser minutes are used up",
    why: (until) =>
      `Browser checks, suites and sessions on ferricheck's locations wait until the trial ends on ${until}. Every other check keeps running, and so does browser work on your own runners.`,
  },
  spend_limit: {
    title: "The spend limit is reached",
    why: (until) =>
      `Browser checks, suites and sessions on ferricheck's locations wait until the period ends on ${until}. Every other check keeps running, and so does browser work on your own runners.`,
  },
};

/** The one thing about billing that needs attention now, if anything does. */
export function BillingNotice({ billing, action }: { billing: BillingSummary; action?: ReactNode }) {
  if (billing.blocked) {
    const refusal = REFUSAL[billing.blocked.reason];
    return (
      <InlineAlert tone="bad" title={refusal.title} action={action}>
        {refusal.why(endsOn(billing.blocked.until))}
      </InlineAlert>
    );
  }
  if (billing.pastDueSince)
    return (
      <InlineAlert tone="warn" title="A payment did not go through" action={action}>
        The plan stays as it is while the payment is retried. Update the payment method to keep it.
      </InlineAlert>
    );
  if (billing.cancelAt)
    return (
      <InlineAlert title={`The subscription ends on ${endsOn(billing.cancelAt)}`} action={action}>
        The plan stays until then, and the organization then moves to Free.
      </InlineAlert>
    );
  return null;
}

/**
 * Browser minutes used this period against those the plan includes, and
 * what the period's invoice would be so far.
 */
export function BrowserMinutes({ billing, className }: { billing: BillingSummary; className?: string }) {
  const included = billing.usage.includedSeconds;
  if (included == null) return null;
  const used = browserMinutes(billing.usage.browserSeconds);
  const allowance = browserMinutes(included);
  const projected = billing.projected;
  const trial = billing.status === "trialing";
  return (
    <div className={cn("flex flex-col gap-5", className)}>
      <Meter label="Browser minutes this period" used={used} limit={allowance} />
      <dl className="grid grid-cols-2 gap-x-6 gap-y-4 sm:grid-cols-4">
        <Figure label="Used" value={count(used)} />
        <Figure label="Included" value={count(allowance)} />
        <Figure label="Beyond included" value={count(Math.max(0, used - allowance))} />
        <Figure label="Period ends" value={endsOn(billing.periodEnd)} />
      </dl>
      {projected && (
        <p className="border-t pt-4 text-muted-foreground">
          {trial ? (
            <>
              Nothing is charged during the trial. The first invoice, on {endsOn(billing.periodEnd)}, is{" "}
              <span className="font-medium text-foreground tabular-nums">
                {amount(projected.baseMinor, projected.currency)}
              </span>
              .
            </>
          ) : (
            <>
              Projected invoice for this period:{" "}
              <span className="font-medium text-foreground tabular-nums">
                {amount(projected.totalMinor, projected.currency)}
              </span>{" "}
              ({amount(projected.baseMinor, projected.currency)} for the plan,{" "}
              {amount(projected.overageMinor, projected.currency)} for minutes beyond the included ones
              {projected.agentMinor > 0 && (
                <>, {amount(projected.agentMinor, projected.currency)} for the agent beyond its credit</>
              )}
              ).
            </>
          )}
        </p>
      )}
    </div>
  );
}

function Figure({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="flex flex-col gap-0.5">
      <dt className="type-label text-muted-foreground">{label}</dt>
      <dd className="type-stat tabular-nums">{value}</dd>
    </div>
  );
}

/** A plan's price in one line: "$29 a month", "$0", or how it is arranged. */
export function priceLine(plan: PlanEntry, catalogue: PlanCatalogue): string | null {
  if (plan.price) return basePrice(plan);
  if (plan.assigned) return catalogue.billing ? "By agreement" : null;
  return catalogue.billing ? money(0, "usd") : null;
}

/**
 * Every plan side by side, generated from the catalogue. `action` renders
 * what the reader can do with each plan; the plan they are on is marked.
 */
export function PlanComparison({
  catalogue,
  current,
  action,
  className,
}: {
  catalogue: PlanCatalogue;
  current?: Schemas["Plan"];
  action?: (plan: PlanEntry) => ReactNode;
  className?: string;
}) {
  const groups = comparison(catalogue);
  const [focused, setFocused] = useState<Schemas["Plan"]>(current ?? catalogue.plans[1]?.id ?? "free");
  const shown = (plan: PlanEntry) => (plan.id === focused ? "" : "max-md:hidden");
  return (
    <div className={cn("flex flex-col gap-3", className)}>
      <div role="group" aria-label="Plan to show" className="flex gap-1 rounded-lg border bg-sunken p-1 md:hidden">
        {catalogue.plans.map((plan) => (
          <button
            key={plan.id}
            type="button"
            aria-pressed={plan.id === focused}
            onClick={() => setFocused(plan.id)}
            className={cn(
              "h-8 min-w-0 flex-auto rounded-md px-2 text-xs font-medium whitespace-nowrap text-muted-foreground sm:px-3 sm:text-sm",
              plan.id === focused && "bg-background text-foreground shadow-xs",
            )}
          >
            {plan.name}
          </button>
        ))}
      </div>
      <div className="overflow-hidden rounded-lg border bg-card">
        <table className="w-full table-fixed border-collapse text-left">
          <caption className="sr-only">What each plan includes</caption>
          <thead>
            <tr className="align-top">
              <th scope="col" className="w-[46%] border-b md:w-[28%]">
                <span className="sr-only">Feature</span>
              </th>
              {catalogue.plans.map((plan) => (
                <th
                  key={plan.id}
                  scope="col"
                  className={cn(
                    "border-b border-l px-4 py-4 font-normal",
                    plan.id === current && "bg-sunken",
                    shown(plan),
                  )}
                >
                  <div className="flex h-full flex-col gap-1">
                    <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
                      <span className="type-card-title">{plan.name}</span>
                      {plan.id === current && (
                        <span className="rounded-full border px-2 py-0.5 type-label text-muted-foreground">
                          Current
                        </span>
                      )}
                    </span>
                    <span className="min-h-5 text-muted-foreground tabular-nums">{priceLine(plan, catalogue)}</span>
                    {action && <div className="pt-3">{action(plan)}</div>}
                  </div>
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {groups.map((group) => (
              <Fragment key={group.title}>
                <tr>
                  <th
                    scope="colgroup"
                    colSpan={2}
                    className="border-b bg-sunken px-4 py-2 type-label text-muted-foreground"
                  >
                    {group.title}
                  </th>
                  {catalogue.plans.length > 1 && (
                    <td
                      colSpan={catalogue.plans.length - 1}
                      aria-hidden="true"
                      className="border-b bg-sunken max-md:hidden"
                    />
                  )}
                </tr>
                {group.rows.map((row) => (
                  <tr key={row.label} className="[&:last-child>*]:border-b-0">
                    <th scope="row" className="border-b px-4 py-2.5 font-normal text-muted-foreground">
                      {row.label}
                    </th>
                    {row.values.map((value, index) => {
                      const plan = catalogue.plans[index]!;
                      return (
                        <td
                          key={plan.id}
                          className={cn(
                            "border-b border-l px-4 py-2.5 tabular-nums",
                            plan.id === current && "bg-sunken/60",
                            shown(plan),
                          )}
                        >
                          {value}
                        </td>
                      );
                    })}
                  </tr>
                ))}
              </Fragment>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

/** What a plan's own price adds in words: "1,500 browser minutes included, then $0.002 a minute". */
export function usageLine(plan: PlanEntry): string | null {
  if (plan.price)
    return `${count(plan.price.includedMinutes)} browser minutes included, then ${minuteRate(plan.price)} a minute`;
  if (plan.browserMinutes != null) return `${count(plan.browserMinutes)} browser minutes a month`;
  return null;
}
