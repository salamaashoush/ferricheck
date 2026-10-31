import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { z } from "zod";
import { browserSessionQuery, sessionNetworkQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { NetworkWaterfall, requestFailed } from "#/components/app/run/browser";
import { SegmentedControl } from "#/components/app/toolbar";
import { isOpen } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/network")({
  validateSearch: z.object({ requests: z.enum(["failed"]).optional().catch(undefined) }),
  loader: async ({ context, params }) => {
    const session = await context.queryClient.ensureQueryData(
      browserSessionQuery(params.org, params.project, params.sessionId),
    );
    if (isOpen(session) || !session.replay) throw notFound();
    await context.queryClient.ensureQueryData(sessionNetworkQuery(params.org, params.project, params.sessionId));
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Session", "Network") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: NetworkTab,
});

function NetworkTab() {
  const { org, project, sessionId } = Route.useParams();
  const { requests } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data } = useSuspenseQuery(sessionNetworkQuery(org, project, sessionId));
  const entries = data?.entries ?? [];
  const failed = entries.filter(requestFailed).length;
  return (
    <>
      <PanelToolbar description="Every request the session's pages made: method, status, timing and size, headers with credentials redacted, no bodies.">
        <SegmentedControl
          label="Requests"
          size="sm"
          value={requests ?? "all"}
          onChange={(value) =>
            void navigate({ search: { requests: value === "all" ? undefined : value }, replace: true })
          }
          items={[
            { value: "all", label: "All", count: entries.length },
            { value: "failed", label: "Failed", tone: "bad", count: failed },
          ]}
        />
      </PanelToolbar>
      <NetworkWaterfall entries={entries} filter={requests ?? "all"} />
    </>
  );
}
