import { createFileRoute, notFound } from "@tanstack/react-router";
import { runQuery } from "#/api/queries";
import { artifactKind } from "#/components/app/run/common";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { TraceSection } from "./-evidence";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/trace")({
  // Kept traces expire; an expired one is listed under Artifacts, not opened.
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId));
    const now = Date.now();
    const live = run.artifacts.some(
      (a) => artifactKind(a) === "trace" && (!a.expiresAt || new Date(a.expiresAt).getTime() > now),
    );
    if (!live) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Trace") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: TraceTab,
});

function TraceTab() {
  const { org, project, runId } = Route.useParams();
  const page = useRunPage(org, project, runId);
  return page.trace ? <TraceSection url={page.artifactUrl(page.trace.name)} size={page.trace.size} /> : null;
}
