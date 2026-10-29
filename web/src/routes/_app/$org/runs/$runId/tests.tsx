import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { z } from "zod";
import { runQuery, runTestsQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { RunTests } from "#/components/app/run/tests";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/runs/$runId/tests")({
  validateSearch: z.object({ test: z.string().optional() }),
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.runId));
    if (run.checkKind !== "browser") throw notFound();
    const tests = await context.queryClient.ensureQueryData(runTestsQuery(params.org, params.runId));
    if (tests.length === 0) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Tests") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: TestsTab,
});

function TestsTab() {
  const { org, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const page = useRunPage(org, runId);
  return (
    <RunTests
      org={org}
      runId={runId}
      tests={page.tests ?? []}
      selected={search.test}
      onSelect={(test) => void navigate({ search: (prev) => ({ ...prev, test }), replace: true, resetScroll: false })}
      locationName={page.locationName}
    />
  );
}
