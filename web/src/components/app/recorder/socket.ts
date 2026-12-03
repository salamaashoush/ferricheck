import { useCallback, useEffect, useRef, useState } from "react";
import type { Schemas } from "#/api/client";
import type { Command } from "#/components/app/recorder/input";
import { MAX_DEVTOOLS_ENTRIES, applyConsoleEntry, applyNetworkEntry } from "#/components/app/session/presets";

export type RecordedStep = Schemas["RecordedStep"];
export type ConsoleEntry = Schemas["ConsoleEntry"];
export type NetworkEntry = Schemas["NetworkEntry"];
export type EmulationState = Schemas["EmulationState"];
export type SetEmulation = Schemas["SetEmulation"];

/**
 * The steps with a recorded one in its place: appended, in place of the
 * last when it supersedes it, or in place of an earlier one the recorder
 * rewrote (a value made a secret).
 */
export function placed(
  steps: RecordedStep[],
  update: { step: RecordedStep; replacesPrevious?: boolean; replacesIndex?: number | null },
): RecordedStep[] {
  const at = update.replacesIndex;
  if (at != null && at < steps.length) return steps.map((step, index) => (index === at ? update.step : step));
  return [...(update.replacesPrevious ? steps.slice(0, -1) : steps), update.step];
}
export type RecorderMode = Schemas["RecorderMode"];
export type PageList = Schemas["PageList"];
/** A dropdown the person pressed on, numbered so the same one offered twice opens twice. */
export type Offered = Schemas["Picker"] & { offer: number };
type Update = Schemas["RecorderUpdate"];

/** `waiting`: connected, but no runner is relaying the browser yet. */
export type Connection = "connecting" | "waiting" | "live" | "reconnecting";

const MAX_RETRY_MS = 5_000;

/** Device pixels the live view is drawn at; 0 by 0 while nothing draws it. */
export type View = { width: number; height: number };

const sameView = (a: View, b: View) => a.width === b.width && a.height === b.height;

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
  active,
  onFrame,
  onEnded,
}: {
  org: string;
  project: string;
  id: string;
  active: boolean;
  onFrame: (message: ArrayBuffer) => void;
  onEnded: () => void;
}) {
  const [connection, setConnection] = useState<Connection>("connecting");
  const [steps, setSteps] = useState<RecordedStep[]>([]);
  const [mode, setMode] = useState<RecorderMode>("recording");
  const [notice, setNotice] = useState<string>();
  const [pages, setPages] = useState<PageList>({ pages: [] });
  const [picker, setPicker] = useState<Offered>();
  const [consoleEntries, setConsoleEntries] = useState<ConsoleEntry[]>([]);
  const [networkEntries, setNetworkEntries] = useState<NetworkEntry[]>([]);
  const [emulation, setEmulationState] = useState<EmulationState | null>(null);
  const offers = useRef(0);
  const socket = useRef<WebSocket | null>(null);
  // What this viewer draws frames at, so the runner sends them no larger;
  // the screen sets it, and a socket opened later starts with it.
  const view = useRef<View>({ width: 0, height: 0 });
  const sentView = useRef<View>({ width: 0, height: 0 });
  const handlers = useRef({ onFrame, onEnded });
  useEffect(() => {
    handlers.current = { onFrame, onEnded };
  });

  useEffect(() => {
    setConsoleEntries([]);
    setNetworkEntries([]);
    setEmulationState(null);
  }, [org, project, id]);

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
          setSteps((current) => placed(current, update));
          break;
        case "mode":
          setMode(update.mode);
          break;
        case "notice":
          setNotice(update.message);
          break;
        case "pages":
          setPages({ pages: update.pages, watched: update.watched });
          break;
        case "picker":
          offers.current += 1;
          setPicker({ ...update, offer: offers.current });
          break;
        case "devtools":
          setConsoleEntries(update.console.slice(-MAX_DEVTOOLS_ENTRIES));
          setNetworkEntries(update.network.slice(-MAX_DEVTOOLS_ENTRIES));
          break;
        case "console":
          setConsoleEntries((current) => applyConsoleEntry(current, update.entry));
          break;
        case "network":
          setNetworkEntries((current) => applyNetworkEntry(current, update.entry));
          break;
        case "emulation": {
          const { type: _type, ...state } = update;
          setEmulationState(state);
          break;
        }
      }
    };
    const connect = () => {
      const scheme = window.location.protocol === "https:" ? "wss" : "ws";
      // This app's own path for the API's /api/v1/orgs/{org}/projects/{project}/sessions/{id}/socket.
      const asked = view.current;
      const next = new WebSocket(
        `${scheme}://${window.location.host}/sockets/sessions/${org}/${project}/${id}?view=${asked.width}x${asked.height}`,
      );
      next.binaryType = "arraybuffer";
      socket.current = next;
      sentView.current = asked;
      next.addEventListener("open", () => {
        attempt = 0;
        // The screen may have changed size while the socket connected.
        if (!sameView(view.current, sentView.current)) {
          sentView.current = view.current;
          next.send(JSON.stringify({ type: "view", ...view.current }));
        }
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
  }, [org, project, id, active]);

  const send = useCallback((command: Command) => {
    const open = socket.current;
    if (open?.readyState === WebSocket.OPEN) open.send(JSON.stringify(command));
  }, []);

  const setView = useCallback((size: View) => {
    view.current = size;
    const open = socket.current;
    if (open?.readyState !== WebSocket.OPEN || sameView(size, sentView.current)) return;
    sentView.current = size;
    open.send(JSON.stringify({ type: "view", ...size }));
  }, []);

  const closePicker = useCallback(() => setPicker(undefined), []);
  const clearConsole = useCallback(() => setConsoleEntries([]), []);
  const clearNetwork = useCallback(() => setNetworkEntries([]), []);
  const navigate = useCallback((url: string) => send({ type: "navigate", url }), [send]);
  const goBack = useCallback(() => send({ type: "go_back" }), [send]);
  const goForward = useCallback(() => send({ type: "go_forward" }), [send]);
  const reload = useCallback(() => send({ type: "reload" }), [send]);
  const newTab = useCallback((url?: string) => send(url ? { type: "new_tab", url } : { type: "new_tab" }), [send]);
  const setEmulation = useCallback((patch: SetEmulation) => send({ type: "set_emulation", ...patch }), [send]);

  return {
    connection,
    steps,
    mode,
    notice,
    pages,
    picker,
    closePicker,
    send,
    setView,
    console: consoleEntries,
    network: networkEntries,
    emulation,
    clearConsole,
    clearNetwork,
    navigate,
    goBack,
    goForward,
    reload,
    newTab,
    setEmulation,
  };
}
