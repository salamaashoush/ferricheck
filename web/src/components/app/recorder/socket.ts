import { useCallback, useEffect, useRef, useState } from "react";
import type { Schemas } from "#/api/client";
import type { Command } from "#/components/app/recorder/input";

export type RecordedStep = Schemas["RecordedStep"];
export type RecorderMode = Schemas["RecorderMode"];
type Update = Schemas["RecorderUpdate"];

/** `waiting`: connected, but no runner is relaying the browser yet. */
export type Connection = "connecting" | "waiting" | "live" | "reconnecting";

const MAX_RETRY_MS = 5_000;

/**
 * A session's live socket (a recording's included): frames go to `onFrame`
 * as they arrive, without a render each; steps, mode and notices are state.
 * It reconnects while `active`, and calls `onEnded` when the server says the
 * session is over.
 */
export function useRecorderSocket({
  org,
  project,
  id,
  kind = "recordings",
  active,
  onFrame,
  onEnded,
}: {
  org: string;
  project: string;
  id: string;
  /** Which of the API's routes the socket is: a recording's or any session's. */
  kind?: "recordings" | "sessions";
  active: boolean;
  onFrame: (message: ArrayBuffer) => void;
  onEnded: () => void;
}) {
  const [connection, setConnection] = useState<Connection>("connecting");
  const [steps, setSteps] = useState<RecordedStep[]>([]);
  const [mode, setMode] = useState<RecorderMode>("recording");
  const [notice, setNotice] = useState<string>();
  const socket = useRef<WebSocket | null>(null);
  const handlers = useRef({ onFrame, onEnded });
  useEffect(() => {
    handlers.current = { onFrame, onEnded };
  });

  useEffect(() => {
    if (!active) return;
    let stopped = false;
    let attempt = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const apply = (update: Update) => {
      switch (update.type) {
        case "waiting":
          setConnection("waiting");
          break;
        case "steps":
          setConnection("live");
          setSteps(update.steps);
          setMode(update.mode);
          break;
        case "recorded":
          setNotice(undefined);
          setSteps((current) => [...(update.replacesPrevious ? current.slice(0, -1) : current), update.step]);
          break;
        case "mode":
          setMode(update.mode);
          break;
        case "notice":
          setNotice(update.message);
          break;
      }
    };
    const connect = () => {
      const scheme = window.location.protocol === "https:" ? "wss" : "ws";
      // This app's own path for the API's /api/v1/orgs/{org}/projects/{project}/{kind}/{id}/socket.
      const next = new WebSocket(`${scheme}://${window.location.host}/sockets/${kind}/${org}/${project}/${id}`);
      next.binaryType = "arraybuffer";
      socket.current = next;
      next.addEventListener("open", () => {
        attempt = 0;
      });
      next.addEventListener("message", (event: MessageEvent<string | ArrayBuffer>) => {
        if (typeof event.data === "string") {
          try {
            apply(JSON.parse(event.data) as Update);
          } catch {
            // A message this version cannot read is skipped, not fatal.
          }
        } else {
          handlers.current.onFrame(event.data);
        }
      });
      next.addEventListener("close", (event) => {
        if (socket.current === next) socket.current = null;
        if (stopped) return;
        if (event.code === 1000) {
          handlers.current.onEnded();
          return;
        }
        setConnection("reconnecting");
        timer = setTimeout(connect, Math.min(MAX_RETRY_MS, 500 * 2 ** attempt++));
      });
    };
    connect();
    return () => {
      stopped = true;
      clearTimeout(timer);
      socket.current?.close();
      socket.current = null;
    };
  }, [org, project, id, kind, active]);

  const send = useCallback((command: Command) => {
    const open = socket.current;
    if (open?.readyState === WebSocket.OPEN) open.send(JSON.stringify(command));
  }, []);

  return { connection, steps, mode, notice, send };
}
