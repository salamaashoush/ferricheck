import { Fragment, useState } from "react";
import { cn } from "cn";
import { comparison, priceLine } from "#/lib/plans";
import type { PlanCatalogue, PlanEntry, PlanId } from "#/lib/plans";

/** Every plan side by side, with compact plan tabs on small viewports. */
export function PlanComparison({ catalogue, className }: { catalogue: PlanCatalogue; className?: string }) {
  const groups = comparison(catalogue);
  const [focused, setFocused] = useState<PlanId>(catalogue.plans[1]?.id ?? "free");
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
                  aria-label={plan.name}
                  className={cn("border-b border-l px-4 py-4 font-normal", shown(plan))}
                >
                  <div className="flex h-full flex-col gap-1">
                    <span className="type-card-title">{plan.name}</span>
                    <span className="min-h-5 text-muted-foreground tabular-nums">{priceLine(plan, catalogue)}</span>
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
                        <td key={plan.id} className={cn("border-b border-l px-4 py-2.5 tabular-nums", shown(plan))}>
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
