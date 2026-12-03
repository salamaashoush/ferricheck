import { Outlet, createFileRoute, notFound, useLocation } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { browserSessionQuery, meQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { DetailLayout, DetailMain, DetailRail, Page } from "#/components/app/page";
import { LiveSteps } from "#/components/app/recorder/panel";
import { SessionCondition, SessionHeader, SessionRail } from "#/components/app/session/header";
import { LiveSession, useLive } from "#/components/app/session/live";
import { Badge } from "#/components/ui/badge";
import { NotFound } from "#/components/app/route-states";
import { SectionPage } from "#/components/app/section-page";
import { PageSkeleton } from "#/components/app/skeletons";
import { isOpen, sessionTitle } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";
import { inProject } from "#/lib/moved";
import { sectionEntry } from "#/lib/navigation";

const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId")({
  loader: async ({ context, params, location }) => {
    // A session is named by its id, so anything else here is a tab Sessions lacks.
    if (!ID.test(params.sessionId)) throw notFound();
    const session = await inProject(context, location, params, { kind: "session", id: params.sessionId }, () =>
      context.queryClient.ensureQueryData(browserSessionQuery(params.org, params.project, params.sessionId)),
    );
    return { crumb: sessionTitle(session) };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  notFoundComponent: SessionNotFound,
  component: SessionPage,
});

function SessionNotFound() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("sessions")}
      org={org}
      project={project}
      description="Browsers on your runners for someone elsewhere to drive, and the profiles that keep them signed in."
    >
      <NotFound />
    </SectionPage>
  );
}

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
            <SessionTabs session={session} params={params} open={open} connectable={connectable} />
          </DetailMain>
          <DetailRail>
            <LiveRecordingStepsRail session={session} me={me} open={open} />
            <SessionRail org={org} project={project} session={session} />
          </DetailRail>
        </DetailLayout>
      </Page>
    </LiveSession>
  );
}

function LiveRecordingStepsRail({ session, me, open }: { session: BrowserSession; me?: string; open: boolean }) {
  const live = useLive();
  const location = useLocation();
  // Show live recorded steps right beside the browser on the Live tab (never duplicating the Steps tab).
  if (!open || !session.recorder || location.pathname.endsWith("/steps")) return null;
  const driving = session.driver?.userId !== undefined && session.driver.userId === me;
  return (
    <div className="mb-5 flex flex-col gap-2.5">
      <div className="flex items-center justify-between gap-2">
        <h2 className="type-heading">Recorded steps</h2>
        <Badge variant="secondary" className="font-mono text-[11px] tabular-nums">
          {live.steps.length}
        </Badge>
      </div>
      <LiveSteps steps={live.steps} send={live.send} driving={driving && live.connection === "live"} />
    </div>
  );
}

function SessionTabs({
  session,
  params,
  open,
  connectable,
}: {
  session: BrowserSession;
  params: { org: string; project: string; sessionId: string };
  open: boolean;
  connectable: boolean;
}) {
  const live = useLive();
  const recordedCount = Array.isArray(session.recording?.actions) ? session.recording.actions.length : undefined;
  const stepCount = open ? live.steps.length : recordedCount;
  return (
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
        {
          label: "Steps",
          to: "/$org/$project/sessions/$sessionId/steps",
          params,
          count: stepCount,
          hidden: !session.recorder,
        },
        { label: "Connect", to: "/$org/$project/sessions/$sessionId/connect", params, hidden: !connectable },
      ]}
    >
      <Outlet />
    </DetailTabs>
  );
}
