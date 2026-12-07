import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { locationQuery, locationSignalsQuery, orgQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { KeyValue } from "#/components/app/key-value";
import { load } from "#/components/app/locations";
import { SettingsCard } from "#/components/app/settings";
import { WarmFloorCard } from "#/components/app/warm-floor-editor";
import { managesLocations } from "#/lib/locations";

export const Route = createFileRoute("/_app/$org/locations/$locationId/_detail/scaling")({
  loader: async ({ context, params }) => {
    const location = await context.queryClient.ensureQueryData(locationQuery(params.org, params.locationId));
    // The operator scales a shared location; nothing here is the organization's to read or set.
    if (!location.private) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Scaling") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ScalingTab,
});

function ScalingTab() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const readOnly = !managesLocations(organization);
  return (
    <>
      <Signal org={org} location={location} />
      <WarmFloorCard org={org} location={location} readOnly={readOnly} />
    </>
  );
}

function Signal({ org, location }: { org: string; location: Location }) {
  const signals = useQuery(locationSignalsQuery(org, location.id));
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const signal = signals.data;
  return (
    <SettingsCard
      id="signal"
      title="Autoscaler signal"
      description="What an autoscaler reads for this location: how many runners it should run now, never fewer than the warm floor."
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
        <CodeBlock code={`${origin}/api/v1/orgs/${org}/locations/${location.slug}/signals`} wrap label="Copy URL" />
        <p className="max-w-[72ch] type-meta text-muted-foreground">
          Read it with an API key that has <span className="font-mono">checks:read</span>.
        </p>
      </div>
    </SettingsCard>
  );
}
