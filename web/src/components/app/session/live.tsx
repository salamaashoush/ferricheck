import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createContext, useCallback, useContext, useMemo, useRef, useState } from "react";
import type { ReactNode, RefObject } from "react";
import { keys, sessionConsoleQuery, sessionReplayQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { Screen } from "#/components/app/recorder/screen";
import type { ScreenHandle } from "#/components/app/recorder/screen";
import { useRecorderSocket } from "#/components/app/recorder/socket";
import type { Connection, PageList } from "#/components/app/recorder/socket";
import { FramePlayer } from "#/components/app/run/browser";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";
import type { Mark, Segment } from "#/components/app/run/browser";
import { isOpen } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";
import { useServerMeta } from "#/lib/meta";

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

/** A tab's name in the strip: its title, else its host, else what it is. */
function tabName(tab: PageList["pages"][number]): string {
  if (tab.title) return tab.title;
  if (!tab.url || tab.url === "about:blank") return "New tab";
  try {
    return new URL(tab.url).host || tab.url;
  } catch {
    return tab.url;
  }
}

/**
 * The browser's tabs, the one shown selected. Only the person in control
 * switches, since every viewer sees the same tab.
 */
function PageTabs({ pages, driving, onSelect }: { pages: PageList; driving: boolean; onSelect: (id: string) => void }) {
  if (pages.pages.length < 2) return null;
  return (
    <Tabs value={pages.watched ?? ""} onValueChange={onSelect}>
      <TabsList aria-label="The browser's tabs" className="max-w-full justify-start overflow-x-auto">
        {pages.pages.map((tab) => (
          <TabsTrigger
            key={tab.id}
            value={tab.id}
            disabled={!driving}
            title={tab.url}
            className="max-w-56 flex-none justify-start"
          >
            <span className="truncate">{tabName(tab)}</span>
          </TabsTrigger>
        ))}
      </TabsList>
    </Tabs>
  );
}

/**
 * The session's page as its runner sees it now. Input reaches it only from
 * the person holding control; everyone else watches.
 */
export function SessionScreen({ session, me }: { session: BrowserSession; me: string | undefined }) {
  const live = useLive();
  const pause = waiting(session, live.connection);
  const driving = !pause && session.driver?.userId !== undefined && session.driver.userId === me;
  const watched = live.pages.pages.find((tab) => tab.id === live.pages.watched)?.url;
  const page =
    session.recorder && session.url
      ? `The page at ${session.url}`
      : watched && watched !== "about:blank"
        ? `The session's page at ${watched}`
        : "The session's page";
  const select = (page: string) => live.send({ type: "select_page", page });
  return (
    <div className="flex flex-col gap-2">
      <PageTabs pages={live.pages} driving={driving} onSelect={select} />
      <Screen
        ref={live.screen}
        send={live.send}
        onView={live.setView}
        picker={live.picker}
        onPickerClose={live.closePicker}
        enabled={driving}
        label={driving ? `${page}; you are in control` : page}
        placeholder={pause ?? "Waiting for the first frame…"}
      />
      <p className="type-meta text-faint">
        {driving
          ? "You are in control: clicks, keys and scrolling reach the page."
          : "Watching. The view follows the tab in use: the one opened, loaded or given input last, by anyone."}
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
  const { plans } = useServerMeta();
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
            !session.record
              ? "It was opened to keep none, or the organization keeps no replays of sessions."
              : session.endedReason === "runner_lost"
                ? "Its runner stopped responding before the replay's first checkpoint, 30 seconds in."
                : session.startedAt
                  ? "Its browser never showed a page, or the replay could not be kept."
                  : "Its browser never started."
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
        <p className="type-meta text-faint">
          {plans
            ? "The frames stop where they reached the plan's size limit for a replay."
            : "The frames stop where they reached the server limit for a replay."}
        </p>
      )}
      {session.endedReason === "runner_lost" && (
        <p className="type-meta text-faint">
          Its runner stopped responding, so the replay ends at its last checkpoint, up to 30 seconds before the runner
          went.
        </p>
      )}
    </div>
  );
}
