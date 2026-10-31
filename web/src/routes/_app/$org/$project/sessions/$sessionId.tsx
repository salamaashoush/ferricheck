import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback, useRef, useState } from "react";
import { CircleDot, Hand, Link2, Square, Eye } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { browserSessionQuery, keys, locationNamesQuery, tunnelQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { ConfirmDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { Screen } from "#/components/app/recorder/screen";
import type { ScreenHandle } from "#/components/app/recorder/screen";
import { useRecorderSocket } from "#/components/app/recorder/socket";
import type { Connection } from "#/components/app/recorder/socket";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Remaining, Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { useAction } from "#/hooks/use-action";
import { OPEN, kindLabel, sessionTitle, startedBy } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";
import { ms } from "#/lib/format";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId")({
  loader: async ({ context, params, location }) => {
    const [session] = await Promise.all([
      inProject(context, location, params, { kind: "session", id: params.sessionId }, () =>
        context.queryClient.ensureQueryData(browserSessionQuery(params.org, params.project, params.sessionId)),
      ),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
    ]);
    if (session.tunnelId)
      await context.queryClient.prefetchQuery(tunnelQuery(params.org, params.project, session.tunnelId));
    return { crumb: sessionTitle(session) };
  },
  head: () => ({ meta: [{ title: "Session · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SessionPage,
});

/** What the viewer waits on before the page appears, or while it is away. */
function waiting(session: BrowserSession, connection: Connection, location: string): string | undefined {
  if (session.stopRequested) return "Ending the session…";
  if (session.status === "queued") return `Waiting for a runner at ${location} to take the session…`;
  if (session.status === "starting") return `Starting a browser at ${location}…`;
  if (connection === "reconnecting") return "The connection dropped; reconnecting…";
  if (connection !== "live") return "Connecting to the browser…";
  return undefined;
}

/** Why it ended, in a sentence. */
function ending(session: BrowserSession, location: string): { tone: Tone; title: string; detail?: string } {
  const minutes = (seconds: number) => ms(seconds * 1000);
  switch (session.endedReason) {
    case "stopped":
      return { tone: "ok", title: "Session ended", detail: "Someone released it; its browser closed." };
    case "time_limit":
      return {
        tone: "ok",
        title: "Session reached its time limit",
        detail: `Sessions end after ${minutes(session.maxSeconds)}.`,
      };
    case "idle":
      return {
        tone: "ok",
        title: "Session ended while unused",
        detail: `Nothing was connected to it for ${minutes(session.idleSeconds)}.`,
      };
    case "cancelled":
      return { tone: "neutral", title: "Session cancelled" };
    case "runner_lost":
      return {
        tone: "bad",
        title: "The runner stopped responding",
        detail: `The runner at ${location} went quiet, so the session ended and its browser is gone.`,
      };
    case "no_runner":
      return {
        tone: "bad",
        title: "No runner started the session",
        detail: session.error ?? `Check that ${location} has a runner online.`,
      };
    default:
      return { tone: "bad", title: "The session failed", detail: session.error ?? "The browser could not be started." };
  }
}

function SessionPage() {
  const { org, project, sessionId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: session } = useSuspenseQuery({
    ...browserSessionQuery(org, project, sessionId),
    // Live events refresh this; polling covers a dropped event stream.
    refetchInterval: (query) => (query.state.data && OPEN.has(query.state.data.status) ? 3000 : false),
  });
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const location = locations.find((l) => l.id === session.locationId)?.name ?? "the location";
  const active = OPEN.has(session.status);
  const [control, setControl] = useState(false);
  const [connect, setConnect] = useState<Schemas["ConnectUrl"]>();
  const screen = useRef<ScreenHandle>(null);
  const onFrame = useCallback((message: ArrayBuffer) => screen.current?.frame(message), []);
  const refresh = useCallback(
    () => void queryClient.invalidateQueries({ queryKey: keys.sessions(org) }),
    [queryClient, org],
  );
  const live = useRecorderSocket({ org, project, id: sessionId, kind: "sessions", active, onFrame, onEnded: refresh });
  const path = { params: { path: { org, project, id: sessionId } } };
  const end = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end", path)), {
    invalidates: [keys.sessions(org), keys.recordings(org)],
  });
  const mint = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/connect", { ...path, body: {} })),
    {
      onSuccess: setConnect,
    },
  );

  const pause = waiting(session, live.connection, location);
  const watching = active && !session.stopRequested && live.connection === "live";
  const driving = watching && control;
  const until = session.startedAt ? Date.parse(session.startedAt) + session.maxSeconds * 1000 : undefined;
  const actions =
    active && session.drivable ? (
      <>
        {session.recorder ? (
          <Button variant="outline" asChild>
            <Link to="/$org/$project/recordings/$recordingId" params={{ org, project, recordingId: session.id }}>
              <CircleDot /> Open the recording
            </Link>
          </Button>
        ) : (
          <Button variant="outline" disabled={!watching} onClick={() => setControl((taking) => !taking)}>
            {control ? <Eye /> : <Hand />}
            {control ? "Stop controlling" : "Take control"}
          </Button>
        )}
        <ConfirmDialog
          title="End this session?"
          description="Its browser closes, and every client connected to it is disconnected."
          action="End session"
          onConfirm={() => end.mutate(undefined)}
        >
          <Button disabled={end.isPending || session.stopRequested}>
            {end.isPending || session.stopRequested ? <Spinner /> : <Square />}
            End session
          </Button>
        </ConfirmDialog>
      </>
    ) : undefined;

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={session.status} className="size-2.5" />}
        title={sessionTitle(session)}
        meta={[
          <StatusBadge key="status" status={session.status} />,
          kindLabel(session),
          location,
          session.status === "active" && until !== undefined && (
            <span key="left">
              <Remaining until={until} /> left
            </span>
          ),
        ]}
        actions={actions}
      />

      {active ? (
        <DetailLayout>
          <DetailMain>
            <Screen
              ref={screen}
              send={live.send}
              enabled={driving}
              label="The session's page. Take control, click to focus, then use the mouse and keyboard as on the site."
              placeholder={pause ?? "Waiting for the first frame…"}
            />
            {/* Below the page, never above it: a line appearing there would move the page under the pointer. */}
            <div className="mt-3 flex flex-col gap-3">
              {live.notice && (
                <InlineAlert tone="warn" title="The browser did not take that">
                  {live.notice}
                </InlineAlert>
              )}
              <p className="type-meta text-faint">
                {pause ??
                  (driving
                    ? "You are driving the page; whoever else is connected sees what you do."
                    : "Watching. The page follows whatever was opened in the browser last.")}
              </p>
            </div>
          </DetailMain>
          <DetailRail label="Session">
            <Details org={org} session={session} location={location} />
            {(session.kind === "cdp" || session.kind === "mcp") && (
              <Section
                title="Connect"
                description={
                  session.kind === "cdp"
                    ? "A CDP WebSocket for connectOverCDP or ferridriver test --connect."
                    : "An MCP endpoint for ferridriver's browser tools."
                }
              >
                {connect ? (
                  <>
                    <CodeBlock code={connect.url} wrap label="Copy connect URL" />
                    <p className="type-meta text-faint">
                      Opens this session only, until <Timestamp iso={connect.expiresAt} />. Treat it as a password.
                    </p>
                  </>
                ) : session.drivable ? (
                  <Button variant="outline" size="sm" disabled={mint.isPending} onClick={() => mint.mutate(undefined)}>
                    {mint.isPending ? <Spinner /> : <Link2 />}
                    Get a connect URL
                  </Button>
                ) : (
                  <p className="text-muted-foreground">Only whoever started it, or a project admin, can connect.</p>
                )}
              </Section>
            )}
          </DetailRail>
        </DetailLayout>
      ) : (
        <DetailLayout>
          <DetailMain>
            <Ended session={session} location={location} />
          </DetailMain>
          <DetailRail label="Session">
            <Details org={org} session={session} location={location} />
          </DetailRail>
        </DetailLayout>
      )}
    </Page>
  );
}

function Details({ org, session, location }: { org: string; session: BrowserSession; location: string }) {
  const tunnel = useQuery({
    ...tunnelQuery(org, session.projectSlug, session.tunnelId ?? ""),
    enabled: Boolean(session.tunnelId),
  }).data;
  return (
    <Section title="Details">
      <Panel className="p-4">
        <KeyValue
          items={[
            { label: "Started by", value: startedBy(session) },
            { label: "Kind", value: kindLabel(session) },
            { label: "Location", value: location },
            ...(tunnel
              ? [
                  {
                    label: "Tunnel",
                    value: (
                      <Link
                        to="/$org/$project/settings/tunnels/$tunnelId"
                        params={{ org, project: tunnel.projectSlug, tunnelId: tunnel.id }}
                        className="font-mono text-link hover:underline"
                      >
                        {tunnel.name}
                      </Link>
                    ),
                  },
                ]
              : []),
            ...(session.url
              ? [{ label: "Opened on", value: <span className="break-all font-mono">{session.url}</span> }]
              : []),
            { label: "Created", value: <Timestamp iso={session.createdAt} absolute /> },
            { label: "Idle timeout", value: ms(session.idleSeconds * 1000) },
            { label: "Time limit", value: ms(session.maxSeconds * 1000) },
          ]}
        />
      </Panel>
    </Section>
  );
}

function Ended({ session, location }: { session: BrowserSession; location: string }) {
  const { tone, title, detail } = ending(session, location);
  return (
    <InlineAlert tone={tone} title={title}>
      {detail}
    </InlineAlert>
  );
}
