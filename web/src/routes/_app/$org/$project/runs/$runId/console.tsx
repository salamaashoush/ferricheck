import { createFileRoute, notFound } from "@tanstack/react-router";
import { runQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ConsoleList } from "#/components/app/run/browser";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/console")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId));
    if (run.checkKind !== "browser") throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Console") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ConsoleTab,
});

function ConsoleTab() {
  const { org, project, runId } = Route.useParams();
  const page = useRunPage(org, project, runId);
  return (
    <>
      <PanelToolbar description="What the page logged and the errors it threw, in order." />
      <ConsoleList console={page.consoleLines} pageErrors={page.run.detail.pageErrors ?? []} />
    </>
  );
}
