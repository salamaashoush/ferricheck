import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { api, unwrap } from "#/api/client";
import { browserSessionQuery, keys, meQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar } from "#/components/app/detail-tabs";
import { LiveSteps, RecorderControls } from "#/components/app/recorder/panel";
import { SessionReplay, SessionScreen, useLive } from "#/components/app/session/live";
import { isOpen, may } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/")({
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: LiveOrReplay,
});

/** The session's page as it is now while it is open; its replay once it ended. */
function LiveOrReplay() {
  const { org, project, sessionId } = Route.useParams();
  const { data: session } = useSuspenseQuery(browserSessionQuery(org, project, sessionId));
  const me = useQuery(meQuery).data?.user.id;
  const live = useLive();
  const queryClient = useQueryClient();
  const asked = useRef(false);
  // Whoever records a journey drives it: control goes to them as the
  // recording comes up, unless someone already holds it.
  const record = session.recorder && session.status === "live" && !session.driver && may(session, "drive") && me;
  useEffect(() => {
    if (!record || asked.current) return;
    asked.current = true;
    void unwrap(
      api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", {
        params: { path: { org, project, id: sessionId } },
      }),
    ).then(() => queryClient.invalidateQueries({ queryKey: keys.sessions(org) }));
  }, [record, org, project, sessionId, queryClient]);
  if (!isOpen(session)) {
    return (
      <>
        {session.replay && (
          <PanelToolbar description="What the session showed, on its own clock: each page it visited along the ruler, console errors marked above it." />
        )}
        <SessionReplay org={org} project={project} session={session} />
      </>
    );
  }
  const driving = session.driver?.userId !== undefined && session.driver.userId === me;
  return (
    <div className="flex flex-col gap-4">
      <SessionScreen org={org} project={project} session={session} me={me} />
      {session.recorder && (
        <div className="grid gap-4 lg:grid-cols-2">
          <RecorderControls mode={live.mode} send={live.send} disabled={!driving || live.connection !== "live"} />
          <LiveSteps steps={live.steps} send={live.send} driving={driving && live.connection === "live"} />
        </div>
      )}
    </div>
  );
}
