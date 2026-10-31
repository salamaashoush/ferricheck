import { createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { browserSessionQuery, sessionConsoleQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ConsoleList } from "#/components/app/run/browser";
import { isOpen } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/console")({
  loader: async ({ context, params }) => {
    const session = await context.queryClient.ensureQueryData(
      browserSessionQuery(params.org, params.project, params.sessionId),
    );
    if (isOpen(session) || !session.replay) throw notFound();
    await context.queryClient.ensureQueryData(sessionConsoleQuery(params.org, params.project, params.sessionId));
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Session", "Console") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ConsoleTab,
});

function ConsoleTab() {
  const { org, project, sessionId } = Route.useParams();
  const { data } = useSuspenseQuery(sessionConsoleQuery(org, project, sessionId));
  return (
    <>
      <PanelToolbar description="What the session's pages logged and the errors they threw, in order." />
      <ConsoleList console={data?.entries ?? []} pageErrors={[]} />
    </>
  );
}
