import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createContext, useCallback, useContext, useMemo, useRef, useState } from "react";
import type { ReactNode, RefObject } from "react";
import { keys, sessionConsoleQuery, sessionReplayQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { Screen } from "#/components/app/recorder/screen";
import type { ScreenHandle } from "#/components/app/recorder/screen";
import { useRecorderSocket } from "#/components/app/recorder/socket";
import type { Connection } from "#/components/app/recorder/socket";
import { FramePlayer } from "#/components/app/run/browser";
import type { Mark, Segment } from "#/components/app/run/browser";
import { isOpen } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";

type Live = ReturnType<typeof useRecorderSocket> & { screen: RefObject<ScreenHandle | null> };

const LiveContext = createContext<Live | null>(null);

/**
 * Keeps the session's live socket open while it is open, for every tab
 * under it: the Live tab draws its frames, the Steps tab lists what the
 * recorder wrote.
 */
export function LiveSession({
  org,
  project,
  session,
  children,
}: {
  org: string;
  project: string;
  session: BrowserSession;
  children: ReactNode;
}) {
  const queryClient = useQueryClient();
  const screen = useRef<ScreenHandle>(null);
  const onFrame = useCallback((message: ArrayBuffer) => screen.current?.frame(message), []);
  const onEnded = useCallback(
    () => void queryClient.invalidateQueries({ queryKey: keys.sessions(org) }),
    [queryClient, org],
  );
  const socket = useRecorderSocket({ org, project, id: session.id, active: isOpen(session), onFrame, onEnded });
  const live = useMemo(() => ({ ...socket, screen }), [socket]);
  return <LiveContext value={live}>{children}</LiveContext>;
}

export function useLive(): Live {
  const live = useContext(LiveContext);
  if (!live) throw new Error("useLive outside a LiveSession");
  return live;
}

/** What the viewer waits on before the page appears, or while it is away. */
function waiting(session: BrowserSession, connection: Connection): string | undefined {
  if (session.stopRequested) return "Ending the session…";
  if (session.status === "queued") return `Waiting for a runner at ${session.locationName} to take the session…`;
  if (session.status === "starting") return `Starting a browser at ${session.locationName}…`;
  if (connection === "reconnecting") return "The connection dropped; reconnecting…";
  if (connection !== "live") return "Connecting to the browser…";
  return undefined;
}

/**
 * The session's page as its runner sees it now. Input reaches it only from
 * the person holding control; everyone else watches.
 */
export function SessionScreen({ session, me }: { session: BrowserSession; me: string | undefined }) {
  const live = useLive();
  const pause = waiting(session, live.connection);
  const driving = !pause && session.driver?.userId !== undefined && session.driver.userId === me;
  const page = session.recorder && session.url ? `The page at ${session.url}` : "The session's page";
  return (
    <div className="flex flex-col gap-2">
      <Screen
        ref={live.screen}
        send={live.send}
        enabled={driving}
        label={driving ? `${page}; you are in control` : page}
        placeholder={pause ?? "Waiting for the first frame…"}
      />
      <p className="type-meta text-faint">
        {driving
          ? "You are in control: clicks, keys and scrolling reach the page."
          : "Watching. The page follows the tab opened last, a client's included."}
        {live.notice && <span className="ml-2 text-warn-foreground">{live.notice}</span>}
      </p>
    </div>
  );
}

/** The pages a session visited as the player's segments, each until the next. */
function segments(pages: { atMs: number; kind: string; url: string; title?: string | null }[], end: number): Segment[] {
  const shown = pages.filter((page) => page.kind !== "closed" && page.url !== "about:blank");
  return shown.map((page, i) => {
    const next = shown[i + 1]?.atMs ?? end;
    return {
      id: `${page.atMs}-${i}`,
      title: page.title || page.url,
      status: "passed",
      startMs: page.atMs,
      durationMs: Math.max(1, next - page.atMs),
    };
  });
}

/** What the session showed, kept after it ended: frames on the session's clock. */
export function SessionReplay({ org, project, session }: { org: string; project: string; session: BrowserSession }) {
  const replay = useQuery(sessionReplayQuery(org, project, session.id));
  const logged = useQuery(sessionConsoleQuery(org, project, session.id));
  const [atMs, setAtMs] = useState(0);
  if (!session.replay) {
    return (
      <Panel>
        <EmptyState
          variant="inline"
          title="This session kept no replay."
          description={
            session.record
              ? "Its browser never showed a page, or the replay could not be kept."
              : "It was opened to keep none, or the organization keeps no replays of sessions."
          }
        />
      </Panel>
    );
  }
  const kept = replay.data;
  if (!kept) return <div aria-busy="true" className="aspect-video animate-pulse rounded-lg border bg-sunken" />;
  const end = Math.max(kept.durationMs, ...kept.frames.map((frame) => frame.atMs));
  const marks: Mark[] = (logged.data?.entries ?? [])
    .filter((entry) => entry.level === "error" && entry.atMs != null)
    .map((entry) => ({ atMs: entry.atMs ?? 0, label: `Console error: ${entry.text.slice(0, 120)}` }));
  return (
    <div className="flex flex-col gap-2">
      <FramePlayer
        steps={segments(kept.pages, end)}
        frames={kept.frames}
        frameUrl={(frame) =>
          `/api/v1/orgs/${org}/projects/${project}/sessions/${session.id}/replay/frames/${kept.frames.indexOf(frame)}`
        }
        atMs={atMs}
        onSeek={setAtMs}
        durationMs={end}
        marks={marks}
        clock="session"
        noun="page"
      />
      {kept.truncated && (
        <p className="type-meta text-faint">The frames stop where they reached the plan's size limit for a replay.</p>
      )}
    </div>
  );
}
