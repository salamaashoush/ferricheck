import { Outlet, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { browserSessionQuery, meQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { DetailLayout, DetailMain, DetailRail, Page } from "#/components/app/page";
import { SessionCondition, SessionHeader, SessionRail } from "#/components/app/session/header";
import { LiveSession } from "#/components/app/session/live";
import { PageSkeleton } from "#/components/app/skeletons";
import { isOpen, sessionTitle } from "#/lib/browser-sessions";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId")({
  loader: async ({ context, params, location }) => {
    const session = await inProject(context, location, params, { kind: "session", id: params.sessionId }, () =>
      context.queryClient.ensureQueryData(browserSessionQuery(params.org, params.project, params.sessionId)),
    );
    return { crumb: sessionTitle(session) };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Session"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SessionPage,
});

function SessionPage() {
  const { org, project, sessionId } = Route.useParams();
  const { data: session } = useSuspenseQuery({
    ...browserSessionQuery(org, project, sessionId),
    // Live events refresh this; polling covers a dropped event stream and
    // moves the time left along.
    refetchInterval: (query) => (query.state.data && isOpen(query.state.data) ? 5000 : false),
  });
  const me = useQuery(meQuery).data?.user.id;
  const params = { org, project, sessionId };
  const open = isOpen(session);
  const connectable = open && (session.kind === "cdp" || session.kind === "mcp");
  return (
    <LiveSession org={org} project={project} session={session}>
      <Page>
        <SessionHeader org={org} project={project} session={session} me={me} />
        <DetailLayout>
          <DetailMain>
            <SessionCondition org={org} project={project} session={session} me={me} />
            <DetailTabs
              label="Session"
              tabs={[
                { label: open ? "Live" : "Replay", to: "/$org/$project/sessions/$sessionId", params },
                {
                  label: "Console",
                  to: "/$org/$project/sessions/$sessionId/console",
                  params,
                  count: session.replay?.console,
                  hidden: open || !session.replay,
                },
                {
                  label: "Network",
                  to: "/$org/$project/sessions/$sessionId/network",
                  params,
                  count: session.replay?.requests,
                  hidden: open || !session.replay,
                },
                { label: "Steps", to: "/$org/$project/sessions/$sessionId/steps", params, hidden: !session.recorder },
                { label: "Connect", to: "/$org/$project/sessions/$sessionId/connect", params, hidden: !connectable },
              ]}
            >
              <Outlet />
            </DetailTabs>
          </DetailMain>
          <DetailRail>
            <SessionRail org={org} project={project} session={session} />
          </DetailRail>
        </DetailLayout>
      </Page>
    </LiveSession>
  );
}
