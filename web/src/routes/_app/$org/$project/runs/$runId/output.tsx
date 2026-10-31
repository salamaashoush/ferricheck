import { createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { runQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/output")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId));
    if (!run.detail.log) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Output") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: OutputTab,
});

function OutputTab() {
  const { org, project, runId } = Route.useParams();
  const { data: run } = useSuspenseQuery(runQuery(org, project, runId));
  return (
    <>
      <PanelToolbar description="What the runner printed while it ran the check, secrets removed." />
      <CodeBlock code={run.detail.log ?? ""} wrap label="Copy log" />
    </>
  );
}
