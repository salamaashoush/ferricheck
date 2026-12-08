import { Outlet, createFileRoute, useRouter } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CircleStop, MoreHorizontal, Pause, Pencil, Play, Trash2 } from "lucide-react";
import { locationInstallQuery, locationQuery, orgQuery, runnerConnectionsQuery, runnerQuery } from "#/api/queries";
import type { Runner } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { InlineAlert } from "#/components/app/inline-alert";
import {
  DrainRunnerDialog,
  RemoveRunnerDialog,
  RenameRunnerDialog,
  RunnerStatus,
  UpgradeModal,
  VersionBadge,
  canDrain,
  load,
  useRunnerActions,
} from "#/components/app/locations";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { ago, percent, when } from "#/lib/format";
import { managesLocations } from "#/lib/locations";

export const Route = createFileRoute("/_app/$org/locations/$locationId/runners/$runnerId")({
  loader: async ({ context, params }) => {
    const runner = await context.queryClient.ensureQueryData(
      runnerQuery(params.org, params.locationId, params.runnerId),
    );
    return { crumb: runner.name };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: RunnerPage,
});

function Condition({
  runner,
  version,
  minimum,
  onResume,
  onUpgrade,
}: {
  runner: Runner;
  version?: string;
  minimum?: string | null;
  onResume: () => void;
  onUpgrade: () => void;
}) {
  if (runner.revokedAt) {
    return (
      <InlineAlert tone="neutral" title={`Removed ${when(runner.revokedAt)}`}>
        {runner.registered
          ? "It can no longer call in. A process with a working key joins again as a new runner. It stays listed for 30 days."
          : "Its token no longer works. It stays listed for 30 days."}
      </InlineAlert>
    );
  }
  if (runner.versionStatus === "unsupported") {
    return (
      <InlineAlert
        tone="bad"
        title={`Runs ${runner.version}; this server accepts ${minimum ?? "a newer version"} or later`}
        action={
          <Button variant="outline" size="sm" onClick={onUpgrade}>
            How to upgrade
          </Button>
        }
      >
        It is refused work and stops until it is upgraded. Started again with the same key and work directory, it is the
        same runner.
      </InlineAlert>
    );
  }
  if (runner.status === "draining") {
    return (
      <InlineAlert tone="info" title={`Draining since ${when(runner.drainAt)}`}>
        It takes no more work and stops once what it is running finishes.
      </InlineAlert>
    );
  }
  if (runner.pausedAt) {
    return (
      <InlineAlert
        tone="neutral"
        title={`Paused ${ago(runner.pausedAt)}`}
        action={
          <Button variant="outline" size="sm" onClick={onResume}>
            Resume
          </Button>
        }
      >
        It stays connected and finishes what it holds, and takes no new work.
      </InlineAlert>
    );
  }
  if (runner.status === "never_connected") {
    return (
      <InlineAlert tone="info" title="Waiting for it to connect">
        Start it with the token shown when it was added. Lost the token? Remove this runner and start one with a
        location key instead.
      </InlineAlert>
    );
  }
  if (runner.status === "lost") {
    return (
      <InlineAlert tone="warn" title={`Silent since ${when(runner.lastSeenAt)}`}>
        It stopped calling in without saying goodbye: the machine, its network or the process went away.
        {runner.registered ? " It is removed after 7 days offline." : ""}
      </InlineAlert>
    );
  }
  if (runner.outdated) {
    return (
      <InlineAlert
        tone="warn"
        title={`Runs ${runner.version}; this server is ${version ?? "newer"}`}
        action={
          <Button variant="outline" size="sm" onClick={onUpgrade}>
            How to upgrade
          </Button>
        }
      >
        Upgrade it so its checks run the way the rest do.
      </InlineAlert>
    );
  }
  return null;
}

function RunnerPage() {
  const { org, locationId, runnerId } = Route.useParams();
  const router = useRouter();
  const { data: runner } = useSuspenseQuery(runnerQuery(org, locationId, runnerId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const admin = managesLocations(organization);
  const share = useQuery(runnerConnectionsQuery(org, locationId, runnerId)).data?.onlineShare7d;
  const install = useQuery({ ...locationInstallQuery(org, locationId), enabled: admin });
  const params = { org, locationId, runnerId };
  const { pause, drain, remove } = useRunnerActions(org, runner);
  const [renaming, setRenaming] = useState(false);
  const [draining, setDraining] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [upgrading, setUpgrading] = useState(false);
  const caps = runner.capabilities;
  const live = !runner.revokedAt;
  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={runner.status} className="size-2.5" />}
        title={runner.name}
        badge={runner.versionStatus === "current" ? undefined : <VersionBadge runner={runner} />}
        meta={[
          <RunnerStatus key="status" runner={runner} />,
          runner.hostname && runner.hostname !== runner.name ? runner.hostname : null,
          runner.version ? (
            <span key="version" className="font-mono type-meta">
              v{runner.version}
            </span>
          ) : null,
          location.minRunnerVersion ? `server takes ${location.minRunnerVersion} or later` : null,
          caps ? `${caps.os} ${caps.arch}` : null,
          runner.registered ? (runner.keyName ? `key ${runner.keyName}` : "key revoked") : "own token",
          runner.connectedAt ? (
            <span key="connected">
              connected <Timestamp iso={runner.connectedAt} />
            </span>
          ) : runner.lastSeenAt ? (
            <span key="seen">
              last call <Timestamp iso={runner.lastSeenAt} />
            </span>
          ) : null,
        ]}
        actions={
          admin &&
          live && (
            <>
              <Button variant="outline" onClick={() => pause.mutate(!runner.pausedAt)} disabled={pause.isPending}>
                {runner.pausedAt ? <Play /> : <Pause />} {runner.pausedAt ? "Resume" : "Pause"}
              </Button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon" aria-label="More actions">
                    <MoreHorizontal />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onSelect={() => setRenaming(true)}>
                    <Pencil /> Rename…
                  </DropdownMenuItem>
                  {canDrain(runner) && (
                    <DropdownMenuItem onSelect={() => setDraining(true)}>
                      <CircleStop /> Drain and stop…
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuSeparator />
                  <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
                    <Trash2 /> Remove…
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </>
          )
        }
      />
      <div className="flex flex-col gap-6">
        <Condition
          runner={runner}
          version={install.data?.version}
          minimum={location.minRunnerVersion}
          onResume={() => pause.mutate(false)}
          onUpgrade={() => setUpgrading(true)}
        />
        <StatStrip
          items={[
            {
              label: "Running",
              value: runner.online ? load(runner.inFlight, runner.slots) : "None",
              sub: "jobs, of its slots",
            },
            {
              label: "Browsers busy",
              value:
                runner.online && caps
                  ? load(caps.slots.browser.total - caps.slots.browser.free, caps.slots.browser.total)
                  : "None",
              sub: "of its browser slots",
            },
            {
              label: "Online",
              value: share == null ? "None" : percent(share * 100),
              sub: "of the last 7 days",
            },
            {
              label: "Last call",
              value: runner.lastSeenAt ? ago(runner.lastSeenAt) : "Never",
              sub: runner.lastSeenAt ? when(runner.lastSeenAt) : "not connected yet",
            },
          ]}
        />
      </div>
      <DetailTabs
        label="Runner"
        tabs={[
          { label: "Runs", to: "/$org/locations/$locationId/runners/$runnerId", params },
          { label: "Capabilities", to: "/$org/locations/$locationId/runners/$runnerId/capabilities", params },
          { label: "Connections", to: "/$org/locations/$locationId/runners/$runnerId/connections", params },
        ]}
      >
        <Outlet />
      </DetailTabs>
      <RenameRunnerDialog
        org={org}
        runner={runner}
        open={renaming}
        onOpenChange={(open) => {
          setRenaming(open);
          if (!open) void router.invalidate();
        }}
      />
      <DrainRunnerDialog
        runner={runner}
        open={draining}
        onOpenChange={setDraining}
        onConfirm={() => drain.mutateAsync(undefined)}
      />
      <RemoveRunnerDialog
        runner={runner}
        open={removing}
        onOpenChange={setRemoving}
        onConfirm={() => remove.mutateAsync(undefined)}
      />
      {install.data && (
        <UpgradeModal
          open={upgrading}
          onOpenChange={setUpgrading}
          version={install.data.version}
          image={install.data.image ?? `ferricheck:${install.data.version}`}
        />
      )}
    </Page>
  );
}
