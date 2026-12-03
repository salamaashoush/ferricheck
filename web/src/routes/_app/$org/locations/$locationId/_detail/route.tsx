import { Outlet, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Server } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationInstallQuery, locationQuery, locationQueueQuery, orgQuery } from "#/api/queries";
import type { Location, QueueDepth } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import {
  LocationCapabilitiesPanel,
  LocationHeader,
  UpgradeModal,
  load,
  needs,
  plural,
} from "#/components/app/locations";
import { Page, Panel } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { ago } from "#/lib/format";
import { managesLocations, mintsLocationKeys } from "#/lib/locations";

export const Route = createFileRoute("/_app/$org/locations/$locationId/_detail")({
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: LocationDetail,
});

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
          ? `${plural(location.checks, "check")} here ${location.checks === 1 ? "has" : "have"} never run. Start a runner with one of its keys.`
          : "Start a runner with one of its keys. It shows here as soon as it joins."}
      </InlineAlert>
    );
  }
  if (location.unsupportedRunners > 0) {
    return (
      <InlineAlert
        tone="bad"
        title={`${plural(location.unsupportedRunners, "runner")} ${location.unsupportedRunners === 1 ? "is" : "are"} older than this server accepts`}
        action={
          manage && (
            <Button variant="outline" size="sm" onClick={onUpgrade}>
              How to upgrade
            </Button>
          )
        }
      >
        This server takes runners from ferricheck {location.minRunnerVersion} on. Older ones are refused work and stop
        until they are upgraded.
      </InlineAlert>
    );
  }
  if (location.maxRunning != null && location.running >= location.maxRunning && location.queued > 0) {
    return (
      <InlineAlert tone="warn" title={`At its cap of ${plural(location.maxRunning, "running job")}`}>
        {plural(location.queued, "job")} {location.queued === 1 ? "waits" : "wait"} until one finishes.
        {manage ? " Raise the cap under Settings if the targets can take more." : ""}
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

function LocationDetail() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = managesLocations(organization);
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
  const params = { org, locationId };
  return (
    <Page>
      <LocationHeader org={org} location={location} admin={admin} />
      {noRunners ? (
        <Panel>
          <EmptyState
            icon={Server}
            title="No runners yet"
            description="A runner is a process you start inside your network. It connects out to ferricheck and takes this location's work."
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
              location.maxRunning == null
                ? {
                    label: "Running",
                    value: load(location.inFlight, location.slots),
                    sub: location.slots > 0 ? "jobs, of the slots online" : "no runner online",
                  }
                : {
                    label: "Running",
                    value: `${location.running} of ${location.maxRunning}`,
                    tone: location.running >= location.maxRunning && location.queued > 0 ? "warn" : undefined,
                    sub: "jobs, of the cap",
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
          {!location.private && <LocationCapabilitiesPanel location={location} />}
        </div>
      )}
      <DetailTabs
        label="Location"
        tabs={[
          { label: "Checks", to: "/$org/locations/$locationId", params, count: location.checks },
          {
            label: "Runners",
            to: "/$org/locations/$locationId/runners",
            params,
            count: location.runnersTotal,
            hidden: !location.private,
          },
          {
            label: "Keys",
            to: "/$org/locations/$locationId/keys",
            params,
            count: location.keys,
            hidden: !location.private || !mintsLocationKeys(organization),
          },
          {
            label: "Queue",
            to: "/$org/locations/$locationId/queue",
            params,
            count: location.queued,
            hidden: !admin,
          },
          {
            label: "Scaling",
            to: "/$org/locations/$locationId/scaling",
            params,
            hidden: !location.private,
          },
          {
            label: "Settings",
            to: "/$org/locations/$locationId/settings",
            params,
            hidden: !location.private,
          },
        ]}
      >
        <Outlet />
      </DetailTabs>
      {manage && install.data && (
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
