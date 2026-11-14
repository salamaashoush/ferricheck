import { createFileRoute, notFound } from "@tanstack/react-router";
import { runContextQuery, runQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { PartPanel } from "./-parts";
import { useRunPage } from "./-shared";
import { PART_LABEL, runParts } from "./-tabs";
import type { Part } from "./-tabs";

/** Every part of a run's evidence after its first, which the Result tab holds. */
export const Route = createFileRoute("/_app/$org/$project/runs/$runId/$part")({
  loader: async ({ context, params }) => {
    const [run, runContext] = await Promise.all([
      context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId)),
      context.queryClient.ensureQueryData(runContextQuery(params.org, params.project, params.runId)),
    ]);
    if (
      !runParts(run, runContext)
        .slice(1)
        .includes(params.part as Part)
    )
      throw notFound();
  },
  head: ({ matches, params }) => ({
    meta: [{ title: tabTitle(matches, PART_LABEL[params.part as Part] ?? params.part) }],
  }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: PartTab,
});

function PartTab() {
  const { org, project, runId, part } = Route.useParams();
  const page = useRunPage(org, project, runId);
  if (part === "steps") return null;
  return <PartPanel part={part as Exclude<Part, "steps">} page={page} org={org} />;
}
