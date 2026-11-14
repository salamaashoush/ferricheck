import { createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { FileQuestion } from "lucide-react";
import { z } from "zod";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { BrowserEvidence } from "./-evidence";
import { PartPanel } from "./-parts";
import { useRunPage } from "./-shared";
import { runParts } from "./-tabs";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/")({
  validateSearch: z.object({ test: z.string().optional() }),
  // A test's sheet opened from the run page itself before tests had a tab of their own.
  beforeLoad: ({ params, search }) => {
    if (search.test) throw redirect({ to: "/$org/$project/runs/$runId/tests", params, search: { test: search.test } });
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ResultTab,
});

function ResultTab() {
  const { org, project, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const page = useRunPage(org, project, runId);
  const first = runParts(page.run, page.context)[0];
  if (first === "steps") {
    return (
      <BrowserEvidence
        run={page.run}
        network={page.network}
        script={page.script}
        frameUrl={page.frameUrl}
        screenshot={page.screenshot && page.artifactUrl(page.screenshot.name)}
        selected={search.step}
        atMs={search.t}
        onNavigate={(step, t) =>
          void navigate({ search: (prev) => ({ ...prev, step, t }), replace: true, resetScroll: false })
        }
      />
    );
  }
  const content = first && <PartPanel part={first} page={page} org={org} />;
  return (
    content || (
      <Panel>
        <EmptyState
          icon={FileQuestion}
          title="Nothing recorded"
          description="The runner sent no evidence for this run beyond its verdict."
        />
      </Panel>
    )
  );
}
