import { Link } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { BellRing, Siren } from "lucide-react";
import type { Schemas } from "#/api/client";
import { checkAlertingQuery, checkQuery } from "#/api/queries";
import { DataTable, TableNote, Truncate } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { statusLabel } from "#/components/app/status";

type Covering = Schemas["CoveringRoute"];

const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

/**
 * A check's Alerts tab: who hears when it fails, now. Every route covering
 * it at its severity, or the organization's fallback when none does, and
 * whom each pages first.
 */
export function CheckAlerting({ org, project, check }: { org: string; project: string; check: string }) {
  const { data } = useSuspenseQuery(checkAlertingQuery(org, project, check));
  const { data: detail } = useSuspenseQuery(checkQuery(org, project, check));
  const fallback = data.routes.length === 1 && data.routes[0]!.fallback;
  return (
    <>
      <PanelToolbar
        description={`Who hears when ${detail.name} fails: every route, the project's or the organization's, covering a ${statusLabel(data.severity).toLowerCase()} incident of it.`}
      />
      <DataTable
        label="Routes covering this check"
        rows={data.routes}
        rowKey={(row) => row.id}
        columns={[
          {
            id: "route",
            header: "Route",
            grow: true,
            cell: (row: Covering) => (
              <Link
                to={row.projectSlug ? "/$org/$project/alerts" : "/$org/alerts"}
                params={{ org, project }}
                className="block max-w-full hover:underline"
              >
                <Truncate className="font-medium">
                  {row.fallback ? "The fallback route" : sentence(row.covers)}
                </Truncate>
              </Link>
            ),
          },
          {
            id: "target",
            header: "Sends to",
            width: "w-56 max-w-56",
            cell: (row: Covering) => (
              <span className="flex min-w-0 items-center gap-2 text-muted-foreground">
                {row.policyId ? <Siren className="size-3.5 shrink-0" /> : <BellRing className="size-3.5 shrink-0" />}
                <Truncate>{row.targetName}</Truncate>
              </span>
            ),
          },
          {
            id: "reaches",
            header: "Pages first",
            width: "w-72 max-w-72",
            hideBelow: "md",
            cell: (row: Covering) => <Truncate className="text-muted-foreground">{row.reaches.join(", ")}</Truncate>,
          },
        ]}
        footer={
          fallback && (
            <TableNote>No route of the project's or the organization's covers it, so the fallback takes it.</TableNote>
          )
        }
        empty={<EmptyState icon={BellRing} title="Nobody hears about it" />}
      />
    </>
  );
}
