import { createFileRoute, useRouter } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MoreHorizontal, Pause, Pencil, Play, Trash2 } from "lucide-react";
import {
  locationInstallQuery,
  locationNamesQuery,
  orgQuery,
  runnerConnectionsQuery,
  runnerQuery,
  runnerRunsQuery,
} from "#/api/queries";
import type { Runner } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import {
  ONLINE_RULE,
  RenameRunnerDialog,
  RevokeRunnerDialog,
  RunnerStatus,
  UpgradeModal,
  load,
  useRunnerActions,
} from "#/components/app/locations";
import { PageHeader } from "#/components/app/page";
import { RunsTable } from "#/components/app/runs-table";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusDot } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { ago, percent, when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/$runnerId")({
  loader: async ({ context, params }) => {
    const runner = await context.queryClient.ensureQueryData(
      runnerQuery(params.org, params.locationId, params.runnerId),
    );
    return { crumb: runner.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Runner"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: RunnerPage,
});

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };
const KINDS: Record<Schemas["JobKind"], string> = {
  run: "check runs",
  trial: "check tests",
  explore: "AI drafts",
  recording: "recordings",
  suite: "suites",
  session: "browser sessions",
};

function Capabilities({ runner }: { runner: Runner }) {
  const caps = runner.capabilities;
  if (!runner.version) {
    return (
      <SettingsCard id="capabilities" title="Capabilities">
        <EmptyState
          variant="inline"
          className="px-0 py-0"
          title="Not known yet."
          description="A runner says what it can do each time it calls in."
        />
      </SettingsCard>
    );
  }
  const missing = (["chromium", "firefox", "webkit"] as const).filter(
    (name) => !runner.browsers.some((browser) => browser.name === name),
  );
  return (
    <SettingsCard
      id="capabilities"
      title="Capabilities"
      description="What it said it can do when it last called in. Work it cannot run goes to another runner."
      hint={
        caps?.labels?.length ? (
          <>
            Labels come from <code className="font-mono type-meta">FERRICHECK_RUNNER_LABELS</code> on the runner.
          </>
        ) : undefined
      }
    >
      <KeyValue
        columns={2}
        items={[
          {
            label: "Runs",
            value: caps ? caps.kinds.map((kind) => KINDS[kind]).join(", ") : "Anything (an older runner)",
          },
          {
            label: "Browsers",
            value:
              runner.browsers.length > 0 ? (
                <>
                  {runner.browsers.map((b) => `${BROWSERS[b.name] ?? b.name} ${b.version}`).join(", ")}
                  {missing.length > 0 && (
                    <span className="text-faint"> ({missing.map((name) => BROWSERS[name]).join(", ")} not found)</span>
                  )}
                </>
              ) : caps && !caps.browsersProbed ? (
                "Checking…"
              ) : (
                "None found"
              ),
          },
          { label: "ferridriver", value: runner.ferridriverVersion ?? "Not found" },
          { label: "Platform", value: caps ? `${caps.os} ${caps.arch}` : "Unknown" },
          {
            label: "Isolation",
            value: caps?.isolation === "sandbox" ? "A sandbox per job" : "Processes on the runner",
          },
          {
            label: "Labels",
            value: caps?.labels?.length ? (
              <span className="font-mono type-meta">{caps.labels?.join(", ")}</span>
            ) : (
              "None"
            ),
          },
          { label: "Tunnels", value: caps?.tunnels ? "Sends a job's traffic through its tunnel" : "No" },
          { label: "Protocol", value: runner.protocol },
        ]}
      />
    </SettingsCard>
  );
}

function Connections({ org, runner }: { org: string; runner: Runner }) {
  const connections = useQuery(runnerConnectionsQuery(org, runner.locationId, runner.id));
  return (
    <SettingsCard
      id="connections"
      title="Connections"
      description="Each stretch it was connected, newest first."
      hint={`The last 30 days. ${ONLINE_RULE}`}
      list={
        <DataTable
          bare
          density="compact"
          label="Connections"
          rows={connections.data?.items}
          loading={connections.isPending}
          error={connections.error}
          rowKey={(c) => c.connectedAt}
          empty={<EmptyState variant="inline" title="It has not connected in the last 30 days." />}
          columns={[
            {
              id: "from",
              header: "Connected",
              grow: true,
              cell: (c) => <Timestamp iso={c.connectedAt} absolute className="text-foreground" />,
            },
            {
              id: "to",
              header: "Until",
              width: "w-56",
              cell: (c) =>
                c.disconnectedAt ? (
                  <Timestamp iso={c.disconnectedAt} absolute className="text-muted-foreground" />
                ) : (
                  <span className="text-ok-foreground">Connected now</span>
                ),
            },
            {
              id: "for",
              header: "For",
              align: "end",
              width: "w-24",
              cell: (c) => <Elapsed from={c.connectedAt} to={c.disconnectedAt} className="text-muted-foreground" />,
            },
            {
              id: "version",
              header: "Version",
              align: "end",
              hideBelow: "sm",
              width: "w-24",
              cell: (c) =>
                c.version ? <span className="font-mono type-meta text-muted-foreground">v{c.version}</span> : "",
            },
          ]}
        />
      }
    />
  );
}

function Condition({
  runner,
  version,
  onResume,
  onUpgrade,
}: {
  runner: Runner;
  version?: string;
  onResume: () => void;
  onUpgrade: () => void;
}) {
  if (runner.revokedAt) {
    return (
      <InlineAlert tone="neutral" title={`Revoked ${when(runner.revokedAt)}`}>
        Its token no longer works. It stays listed for 30 days.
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
        Start it with the token shown when it was added. Lost the token? Revoke this runner and add another.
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
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const share = useQuery(runnerConnectionsQuery(org, locationId, runnerId)).data?.onlineShare7d;
  const install = useQuery({ ...locationInstallQuery(org, locationId), enabled: admin });
  const runs = useQuery(runnerRunsQuery(org, runnerId));
  const names = useQuery(locationNamesQuery(org));
  const { pause, revoke } = useRunnerActions(org, runner);
  const [renaming, setRenaming] = useState(false);
  const [revoking, setRevoking] = useState(false);
  const [upgrading, setUpgrading] = useState(false);
  const caps = runner.capabilities;
  const live = !runner.revokedAt;
  return (
    <>
      <PageHeader
        lead={<StatusDot status={runner.status} className="size-2.5" />}
        title={runner.name}
        badge={runner.outdated && live ? <Badge variant="outline">Outdated</Badge> : undefined}
        meta={[
          <RunnerStatus key="status" runner={runner} />,
          runner.version ? <span className="font-mono type-meta">v{runner.version}</span> : null,
          caps ? `${caps.os} ${caps.arch}` : null,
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
                  <DropdownMenuSeparator />
                  <DropdownMenuItem variant="destructive" onSelect={() => setRevoking(true)}>
                    <Trash2 /> Revoke…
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
      <Capabilities runner={runner} />
      <SettingsCard
        id="runs"
        title="Recent runs"
        description="The last check runs it ran."
        list={
          <RunsTable
            bare
            org={org}
            showCheck
            runs={runs.data?.items}
            loading={runs.isPending}
            error={runs.error}
            onRetry={() => void runs.refetch()}
            locationName={new Map((names.data ?? []).map((l) => [l.id, l.name]))}
            empty={<EmptyState variant="inline" title="No runs yet." />}
          />
        }
      />
      <Connections org={org} runner={runner} />
      <RenameRunnerDialog
        org={org}
        runner={runner}
        open={renaming}
        onOpenChange={(open) => {
          setRenaming(open);
          if (!open) void router.invalidate();
        }}
      />
      <RevokeRunnerDialog
        runner={runner}
        open={revoking}
        onOpenChange={setRevoking}
        onConfirm={() => revoke.mutateAsync(undefined)}
      />
      {install.data && (
        <UpgradeModal
          open={upgrading}
          onOpenChange={setUpgrading}
          version={install.data.version}
          image={install.data.image ?? `ferricheck:${install.data.version}`}
        />
      )}
    </>
  );
}
