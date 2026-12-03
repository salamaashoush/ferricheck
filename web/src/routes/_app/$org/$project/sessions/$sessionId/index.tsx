import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Code2, Save } from "lucide-react";
import { useEffect, useRef } from "react";
import { api, unwrap } from "#/api/client";
import { browserSessionQuery, keys, meQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar } from "#/components/app/detail-tabs";
import { InlineAlert } from "#/components/app/inline-alert";
import { LiveSteps, RecorderControls } from "#/components/app/recorder/panel";
import { SessionReplay, SessionScreen, useLive } from "#/components/app/session/live";
import { Button } from "#/components/ui/button";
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
  const navigate = useNavigate();
  const asked = useRef(false);
  const open = isOpen(session);
  const wasRecordingOpen = useRef(open && session.recorder);
  // When a live recording finishes with recorded steps, land straight on the
  // Steps & Codegen tab instead of stranding the user on the video replay tab.
  useEffect(() => {
    if (open && session.recorder) {
      wasRecordingOpen.current = true;
      return;
    }
    if (wasRecordingOpen.current && !open && session.recorder && session.recording?.spec) {
      wasRecordingOpen.current = false;
      void navigate({
        to: "/$org/$project/sessions/$sessionId/steps",
        params: { org, project, sessionId },
        replace: true,
      });
    }
  }, [open, session.recorder, session.recording?.spec, navigate, org, project, sessionId]);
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
  if (!open) {
    const recordedSpec = session.recording?.spec;
    const recordedSteps = Array.isArray(session.recording?.actions) ? session.recording.actions.length : 0;
    const stepLabel = recordedSteps === 1 ? "1 step recorded" : `${recordedSteps} steps recorded`;
    return (
      <div className="flex flex-col gap-4">
        {session.recorder && recordedSpec && (
          <InlineAlert
            tone="info"
            title={`${recordedSteps > 0 ? stepLabel : "Recording saved"} — codegen is ready`}
            action={
              <div className="flex flex-wrap items-center gap-2">
                <Button size="sm" variant="outline" asChild>
                  <Link to="/$org/$project/sessions/$sessionId/steps" params={{ org, project, sessionId }}>
                    <Code2 className="size-3.5" />
                    View &amp; export code
                  </Link>
                </Button>
                <Button size="sm" asChild>
                  <Link
                    to="/$org/$project/checks/new"
                    params={{ org, project }}
                    search={{ kind: "browser", recording: sessionId }}
                  >
                    <Save className="size-3.5" />
                    Use as check
                  </Link>
                </Button>
              </div>
            }
          >
            Export as Ferridriver TS, Playwright, Rust #[ferritest], or BDD Gherkin .feature on the Steps tab.
          </InlineAlert>
        )}
        {session.replay && (
          <PanelToolbar description="What the session showed, on its own clock: each page it visited along the ruler, console errors marked above it." />
        )}
        <SessionReplay org={org} project={project} session={session} />
      </div>
    );
  }
  const driving = session.driver?.userId !== undefined && session.driver.userId === me;
  return (
    <div className="flex flex-col gap-4">
      {session.recorder && (
        <div className="grid gap-3 xl:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
          <RecorderControls mode={live.mode} send={live.send} disabled={!driving || live.connection !== "live"} />
          <LiveSteps steps={live.steps} send={live.send} driving={driving && live.connection === "live"} />
        </div>
      )}
      <SessionScreen org={org} project={project} session={session} me={me} />
    </div>
  );
}
