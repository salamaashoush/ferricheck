import { createFileRoute, notFound } from "@tanstack/react-router";
import { runContextQuery, runQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { Differences } from "#/components/app/run/common";
import { runStatus } from "#/components/app/status";
import { when } from "#/lib/format";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/changes")({
  // Only a failure has a last pass to compare with.
  loader: async ({ context, params }) => {
    const [run, runContext] = await Promise.all([
      context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId)),
      context.queryClient.ensureQueryData(runContextQuery(params.org, params.project, params.runId)),
    ]);
    const status = runStatus(run);
    if ((status !== "failed" && status !== "error") || !runContext.diff || !runContext.lastPass) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Changes") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ChangesTab,
});

function ChangesTab() {
  const { org, project, runId } = Route.useParams();
  const page = useRunPage(org, project, runId);
  const lastPass = page.context.lastPass;
  return (
    <>
      <PanelToolbar
        description={`What differs from the last pass, ${lastPass ? when(lastPass.startedAt) : ""} at ${page.location}.`}
      />
      <Differences items={page.changes} />
    </>
  );
}
