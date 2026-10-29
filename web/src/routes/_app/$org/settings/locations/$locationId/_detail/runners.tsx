import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Server } from "lucide-react";
import { cn } from "cn";
import { locationQuery, orgQuery, runnersQuery } from "#/api/queries";
import type { Runner } from "#/api/queries";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import {
  LocationHeader,
  locationTitle,
  ONLINE_RULE,
  RunnerMenu,
  RunnerStatus,
  load,
  plural,
} from "#/components/app/locations";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/")({
  head: ({ matches }) => ({ meta: [{ title: locationTitle(matches, "Runners") }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Runners,
});

function Runners() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const runners = useQuery({ ...runnersQuery(org, locationId), enabled: admin && location.private });
  const active = (runners.data ?? []).filter((runner) => !runner.revokedAt);
  const online = active.filter((runner) => runner.online).length;
  const paused = active.filter((runner) => runner.pausedAt).length;
  const add = (
    <Button asChild size="sm">
      <Link to="/$org/settings/locations/$locationId/runners/new" params={{ org, locationId }}>
        Add a runner
      </Link>
    </Button>
  );
  return (
    <>
      <LocationHeader org={org} location={location} active="Runners" admin={admin} />
      {!admin ? (
        <SettingsCard id="runners" title="Runners">
          <EmptyState
            variant="inline"
            className="px-0 py-0"
            title="Only owners and admins manage runners."
            description={`${location.runnersOnline} of ${plural(location.runnersTotal, "runner")} online.`}
          />
        </SettingsCard>
      ) : (
        <SettingsCard
          id="runners"
          title="Runners"
          description="Each runner is a ferricheck process started with its own token. It connects out and takes this location's work."
          hint={
            active.length > 0
              ? `${plural(active.length, "runner")}, ${online} online${paused > 0 ? `, ${paused} paused` : ""}. ${ONLINE_RULE}${(runners.data?.length ?? 0) > active.length ? " Revoked runners stay listed for 30 days." : ""}`
              : undefined
          }
          list={
            <DataTable<Runner>
              bare
              label="Runners"
              rows={runners.data}
              loading={runners.isPending}
              error={runners.error}
              onRetry={() => void runners.refetch()}
              rowKey={(runner) => runner.id}
              empty={
                <EmptyState
                  icon={Server}
                  title="No runners yet"
                  description="Start a runner inside your network. It connects out and takes this location's work."
                  action={add}
                />
              }
              columns={[
                { id: "status", header: "Status", width: "w-40", cell: (runner) => <RunnerStatus runner={runner} /> },
                {
                  id: "name",
                  header: "Runner",
                  grow: true,
                  cell: (runner) => (
                    <span className="flex min-w-0 items-center gap-2">
                      <Link
                        to="/$org/settings/locations/$locationId/runners/$runnerId"
                        params={{ org, locationId, runnerId: runner.id }}
                        className={cn("truncate", rowLink, runner.revokedAt && "text-muted-foreground")}
                      >
                        {runner.name}
                      </Link>
                      {runner.outdated && !runner.revokedAt && (
                        <Badge variant="outline" className="shrink-0">
                          Outdated
                        </Badge>
                      )}
                    </span>
                  ),
                },
                {
                  id: "version",
                  header: "Version",
                  hideBelow: "sm",
                  cell: (runner) =>
                    runner.version ? (
                      <span className="font-mono type-meta text-muted-foreground">v{runner.version}</span>
                    ) : (
                      ""
                    ),
                },
                {
                  id: "running",
                  header: "Running",
                  align: "end",
                  hideBelow: "md",
                  cell: (runner) =>
                    runner.online ? <span className="tabular-nums">{load(runner.inFlight, runner.slots)}</span> : "",
                },
                {
                  id: "seen",
                  header: "Last call",
                  align: "end",
                  hideBelow: "md",
                  cell: (runner) =>
                    runner.lastSeenAt ? (
                      <Timestamp iso={runner.lastSeenAt} className={cn("text-muted-foreground", aboveRowLink)} />
                    ) : (
                      ""
                    ),
                },
                {
                  id: "actions",
                  header: <span className="sr-only">Actions</span>,
                  width: "w-10",
                  className: aboveRowLink,
                  cell: (runner) => <RunnerMenu org={org} runner={runner} />,
                },
              ]}
            />
          }
        />
      )}
    </>
  );
}
