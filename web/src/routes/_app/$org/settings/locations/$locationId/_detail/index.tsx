import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { MapPin } from "lucide-react";
import { locationChecksQuery, locationQuery } from "#/api/queries";
import type { LocationCheck } from "#/api/queries";
import { DataTable, TableNote, rowLink } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { plural } from "#/components/app/locations";
import { StatusBadge } from "#/components/app/status";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/_detail/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Location") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ChecksTab,
});

function ChecksTab() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const checks = useQuery(locationChecksQuery(org, locationId));
  const exclusive = location.private && location.exclusiveChecks > 0;
  return (
    <>
      <PanelToolbar description="This organization's checks that run at this location." />
      <DataTable<LocationCheck>
        label="Checks here"
        rows={checks.data}
        loading={checks.isPending}
        error={checks.error}
        onRetry={() => void checks.refetch()}
        rowKey={(check) => check.id}
        empty={
          <EmptyState
            icon={MapPin}
            title="No check runs here yet"
            description="Pick this location in a check's Locations to run it here."
          />
        }
        footer={
          exclusive && (
            <TableNote>
              {`${plural(location.exclusiveChecks, "check")} ${location.exclusiveChecks === 1 ? "runs" : "run"} nowhere else, so the location cannot be deleted until ${location.exclusiveChecks === 1 ? "it moves" : "they move"}.`}
            </TableNote>
          )
        }
        columns={[
          {
            id: "name",
            header: "Check",
            grow: true,
            cell: (check) => (
              <span className="flex min-w-0 items-center gap-2">
                <Link
                  to="/$org/$project/checks/$checkId"
                  params={{ org, project: check.projectSlug, checkId: check.id }}
                  className={`truncate ${rowLink}`}
                >
                  {check.name}
                </Link>
                {!check.enabled && <StatusBadge status="paused" className="shrink-0" />}
              </span>
            ),
          },
          {
            id: "where",
            header: "Locations",
            width: "w-36",
            cell: (check) =>
              check.exclusive ? <span>Only here</span> : <span className="text-muted-foreground">Also elsewhere</span>,
          },
        ]}
      />
    </>
  );
}
