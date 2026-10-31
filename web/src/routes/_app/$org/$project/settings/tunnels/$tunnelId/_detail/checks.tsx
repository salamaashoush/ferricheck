import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { tunnelChecksQuery } from "#/api/queries";
import type { Check } from "#/api/queries";
import { DataTable, rowLink } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { KindIcon, StatusBadge, kindLabel } from "#/components/app/status";

export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/$tunnelId/_detail/checks")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Tunnel", "Checks") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ChecksTab,
});

function ChecksTab() {
  const { org, project, tunnelId } = Route.useParams();
  const checks = useQuery(tunnelChecksQuery(org, project, tunnelId));
  return (
    <>
      <PanelToolbar description="Checks whose connections leave through this tunnel. While it has no agent their runs are not judged, and it cannot be deleted until they move off it." />
      <DataTable<Check>
        label="Checks through the tunnel"
        rows={checks.data}
        loading={checks.isPending}
        error={checks.error}
        onRetry={() => void checks.refetch()}
        rowKey={(check) => check.id}
        empty={
          <EmptyState
            variant="inline"
            title="No checks use this tunnel."
            description="Pick it under Network in a check's form."
          />
        }
        columns={[
          {
            id: "status",
            header: "Status",
            width: "w-32",
            cell: (check) => <StatusBadge status={check.enabled ? check.status : "paused"} />,
          },
          {
            id: "name",
            header: "Check",
            grow: true,
            cell: (check) => (
              <Link
                to="/$org/$project/checks/$checkId"
                params={{ org, project, checkId: check.id }}
                className={`truncate ${rowLink}`}
              >
                {check.name}
              </Link>
            ),
          },
          {
            id: "kind",
            header: "Kind",
            hideBelow: "sm",
            cell: (check) => (
              <span className="flex items-center gap-1.5 text-muted-foreground">
                <KindIcon kind={check.kind} /> {kindLabel(check.kind)}
              </span>
            ),
          },
        ]}
      />
    </>
  );
}
