import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Server } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  keys,
  locationChecksQuery,
  locationInstallQuery,
  locationQuery,
  locationQueueQuery,
  locationSignalsQuery,
  orgQuery,
} from "#/api/queries";
import type { Location, LocationCheck, QueueDepth } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, rowLink } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { LocationHeader, locationTitle, UpgradeModal, load, plural } from "#/components/app/locations";
import { Panel } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/")({
  head: ({ matches }) => ({ meta: [{ title: locationTitle(matches) }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Overview,
});

const KINDS: Record<Schemas["JobKind"], string> = {
  run: "Check run",
  trial: "Check test",
  explore: "AI draft",
  recording: "Recording",
  suite: "Suite unit",
  session: "Browser session",
};

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };

/** What a group of waiting work needs, in words. */
function needs(row: QueueDepth): string {
  const parts = [KINDS[row.kind]];
  const browsers = row.browsers?.length ? row.browsers : row.browser ? [row.browser] : [];
  if (browsers.length > 0) parts.push(browsers.map((b) => BROWSERS[b] ?? b).join(" and "));
  if (row.labels.length > 0) parts.push(`labels ${row.labels.join(", ")}`);
  if (row.isolation === "sandbox") parts.push("sandboxed");
  return parts.join(", ");
}

/** The one thing about the location that needs a look, if anything does. */
function Condition({
  location,
  manage,
  unsatisfiable,
  onResume,
  onUpgrade,
}: {
  location: Location;
  manage: boolean;
  unsatisfiable: QueueDepth[];
  onResume: () => void;
  onUpgrade: () => void;
}) {
  if (location.status === "paused" && location.pausedAt) {
    return (
      <InlineAlert
        tone="neutral"
        title={
          <>
            Paused <Timestamp iso={location.pausedAt} />
          </>
        }
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onResume}>
              Resume location
            </Button>
          )
        }
      >
        Scheduled checks here are skipped without alerting, and work asked for here is refused.
      </InlineAlert>
    );
  }
  if (location.status === "offline") {
    return (
      <InlineAlert
        tone={location.attention ? "bad" : "neutral"}
        title={
          <>
            No runner online since <Timestamp iso={location.lastSeenAt ?? location.createdAt} />
          </>
        }
      >
        {location.checks > 0
          ? `${plural(location.checks, "check")} here ${location.checks === 1 ? "is" : "are"} not running.${location.offlineSince ? " Admins were told." : ""}`
          : location.offlineAlertMinutes == null
            ? "No check runs here and its offline alert is off."
            : `No check runs here. Admins hear when it has been offline ${location.offlineAlertMinutes} minutes.`}
      </InlineAlert>
    );
  }
  if (location.status === "never_connected") {
    return (
      <InlineAlert
        tone={location.attention ? "bad" : "info"}
        title={location.attention ? "No runner has ever connected" : "Waiting for a runner to connect"}
      >
        {location.attention
          ? `${plural(location.checks, "check")} here ${location.checks === 1 ? "has" : "have"} never run. Start a runner with its token.`
          : "Start a runner with the token shown when it was added. It shows here as soon as it calls in."}
      </InlineAlert>
    );
  }
  if (location.outdatedRunners > 0) {
    return (
      <InlineAlert
        tone="warn"
        title={`${plural(location.outdatedRunners, "runner")} ${location.outdatedRunners === 1 ? "runs" : "run"} an older ferricheck`}
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onUpgrade}>
              How to upgrade
            </Button>
          )
        }
      >
        Upgrade {location.outdatedRunners === 1 ? "it" : "them"} so checks run the same way at every location.
      </InlineAlert>
    );
  }
  if (unsatisfiable.length > 0) {
    return (
      <InlineAlert tone="warn" title="Some waiting work no runner here can run">
        {needs(unsatisfiable[0]!)} needs a runner that has it. It is settled as not run shortly after it falls due.
      </InlineAlert>
    );
  }
  return null;
}

function WaitingWork({
  queue,
  online,
}: {
  queue: { data?: QueueDepth[]; isPending: boolean; error: Error | null };
  online: boolean;
}) {
  return (
    <SettingsCard
      id="waiting"
      title="Waiting work"
      description="Work due here that no runner has taken yet, by what it needs."
      list={
        <DataTable
          bare
          density="compact"
          label="Waiting work"
          rows={queue.data}
          loading={queue.isPending}
          error={queue.error}
          rowKey={(row) => `${row.kind}-${row.browser}-${row.browsers?.join()}-${row.labels.join()}-${row.priority}`}
          empty={<EmptyState variant="inline" title="Nothing waiting." description="Runners here keep up." />}
          columns={[
            { id: "needs", header: "Needs", grow: true, cell: (row) => needs(row) },
            {
              id: "queued",
              header: "Queued",
              align: "end",
              width: "w-20",
              cell: (row) => <span className="tabular-nums">{row.queued}</span>,
            },
            {
              id: "oldest",
              header: "Waiting since",
              align: "end",
              hideBelow: "sm",
              cell: (row) =>
                row.oldestDueAt ? <Timestamp iso={row.oldestDueAt} className="text-muted-foreground" /> : "",
            },
            {
              id: "runner",
              header: "A runner here",
              width: "w-36",
              cell: (row) =>
                !online ? (
                  <span className="text-muted-foreground">None online</span>
                ) : row.satisfiable ? (
                  <span className="text-muted-foreground">Can run it</span>
                ) : (
                  <StatusBadge status="degraded" label="None can" />
                ),
            },
          ]}
        />
      }
    />
  );
}

function Scaling({ org, location }: { org: string; location: Location }) {
  const signals = useQuery(locationSignalsQuery(org, location.id));
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const signal = signals.data;
  return (
    <SettingsCard
      id="scaling"
      title="Scaling"
      description="What an autoscaler reads for this location: how many runners it should run now, never fewer than the warm floor."
      hint={
        <Link
          to="/$org/settings/locations/$locationId/settings"
          params={{ org, locationId: location.id }}
          hash="warm-floor"
          className="text-link hover:underline"
        >
          Set the warm floor
        </Link>
      }
    >
      <KeyValue
        columns={2}
        items={[
          { label: "Runners online", value: signal ? signal.workers : "…" },
          { label: "Runners wanted now", value: signal ? signal.desiredWorkers : "…" },
          { label: "Warm floor now", value: location.desiredMinimum },
          {
            label: "Free job slots",
            value: signal ? load(signal.slots.cpu.free, signal.slots.cpu.total) : "…",
          },
        ]}
      />
      <div className="flex flex-col gap-1.5">
        <span className="type-label text-faint">Signal for KEDA or your autoscaler</span>
        <CodeBlock code={`${origin}/api/v1/orgs/${org}/locations/${location.id}/signals`} wrap label="Copy URL" />
      </div>
    </SettingsCard>
  );
}

function Checks({ org, location }: { org: string; location: Location }) {
  const checks = useQuery(locationChecksQuery(org, location.id));
  return (
    <SettingsCard
      id="checks"
      title="Checks here"
      description="This organization's checks that run at this location."
      hint={
        location.private && location.exclusiveChecks > 0
          ? `${plural(location.exclusiveChecks, "check")} ${location.exclusiveChecks === 1 ? "runs" : "run"} nowhere else, so the location cannot be deleted until ${location.exclusiveChecks === 1 ? "it moves" : "they move"}.`
          : undefined
      }
      list={
        <DataTable<LocationCheck>
          bare
          label="Checks here"
          rows={checks.data}
          loading={checks.isPending}
          error={checks.error}
          onRetry={() => void checks.refetch()}
          rowKey={(check) => check.id}
          empty={<EmptyState variant="inline" title="No check runs here yet." />}
          columns={[
            {
              id: "name",
              header: "Check",
              grow: true,
              cell: (check) => (
                <span className="flex min-w-0 items-center gap-2">
                  <Link
                    to="/$org/checks/$checkId"
                    params={{ org, checkId: check.id }}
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
                check.exclusive ? (
                  <span>Only here</span>
                ) : (
                  <span className="text-muted-foreground">Also elsewhere</span>
                ),
            },
          ]}
        />
      }
    />
  );
}

function Overview() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const manage = admin && location.private;
  const queue = useQuery({ ...locationQueueQuery(org, locationId), enabled: admin });
  const install = useQuery({ ...locationInstallQuery(org, locationId), enabled: manage });
  const [upgrading, setUpgrading] = useState(false);
  const resume = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id: locationId } },
          body: { paused: false },
        }),
      ),
    { success: `${location.name} resumed`, invalidates: [[...keys.org(org), "locations"]] },
  );
  const unsatisfiable = (queue.data ?? []).filter((row) => !row.satisfiable);
  const oldest = (queue.data ?? [])
    .map((row) => row.oldestDueAt)
    .filter((at): at is string => Boolean(at))
    .sort()[0];
  const noRunners = location.private && location.runnersTotal === 0;
  return (
    <>
      <LocationHeader org={org} location={location} active="Overview" admin={admin} />
      {noRunners ? (
        <Panel>
          <EmptyState
            icon={Server}
            title="No runners yet"
            description="A runner is a process you start inside your network. It connects out to ferricheck and takes this location's work."
            action={
              manage && (
                <Button asChild size="sm">
                  <Link to="/$org/settings/locations/$locationId/runners/new" params={{ org, locationId }}>
                    Add a runner
                  </Link>
                </Button>
              )
            }
          />
        </Panel>
      ) : (
        <div className="flex flex-col gap-6">
          <Condition
            location={location}
            manage={manage}
            unsatisfiable={unsatisfiable}
            onResume={() => resume.mutate(undefined)}
            onUpgrade={() => setUpgrading(true)}
          />
          <StatStrip
            items={[
              {
                label: "Runners online",
                value: location.private
                  ? `${location.runnersOnline} of ${location.runnersTotal}`
                  : location.runnersOnline,
                tone: location.attention ? "bad" : undefined,
                sub: location.lastSeenAt ? `last call ${ago(location.lastSeenAt)}` : "never connected",
              },
              {
                label: "Running",
                value: load(location.inFlight, location.slots),
                sub: location.slots > 0 ? "jobs, of the slots online" : "no runner online",
              },
              {
                label: "Queued",
                value: location.queued,
                tone: unsatisfiable.length > 0 ? "warn" : undefined,
                sub: oldest ? `oldest due ${ago(oldest)}` : "nothing waiting",
              },
              {
                label: "Checks here",
                value: location.checks,
                sub: location.checks > 0 ? `${location.exclusiveChecks} only here` : "none yet",
              },
            ]}
          />
        </div>
      )}
      {admin && !noRunners && <WaitingWork queue={queue} online={location.runnersOnline > 0} />}
      {location.private && !noRunners && <Scaling org={org} location={location} />}
      <Checks org={org} location={location} />
      {manage && install.data && (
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
