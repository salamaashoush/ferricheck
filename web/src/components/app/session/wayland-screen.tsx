import { useEffect, useImperativeHandle, useRef, useState } from "react";
import type { Ref } from "react";
import type { ClosableLink, Event as WlandEvent, Wland } from "wland/client";

export type WaylandScreenStatus = "connecting" | "connected" | "fallback" | "closed";

export type WaylandScreenHandle = {
  capturePng: () => Promise<Blob | null>;
};

export type WaylandScreenProps = {
  ref?: Ref<WaylandScreenHandle>;
  url: string;
  driving: boolean;
  label: string;
  aspectRatio?: number;
  placeholder?: string;
  onStatus?: (status: WaylandScreenStatus, detail?: string) => void;
  onFallback?: (reason: string) => void;
};

const CLOSE_REASONS = new Map<number, string>([
  [4000, "Another viewer took over the Wayland display"],
  [4009, "Session control changed"],
  [4409, "Wayland display is inactive for this session"],
  [4404, "Wayland display is unavailable for this session"],
  [1008, "Wayland display authorization failed"],
  [1013, "Wayland display stream fell behind"],
]);

function closeReason(code: number, reason: string): string {
  const trimmed = reason.trim();
  if (trimmed) return trimmed;
  return CLOSE_REASONS.get(code) ?? `Wayland stream closed (${code})`;
}

/**
 * Single-attempt WebSocket link for wland that surfaces exact close codes
 * (4000, 4009, 4409, 4404, etc.) instead of spinning in a reconnect loop on
 * terminal session states.
 */
function createSessionWsLink(url: string, onSocketClose: (code: number, reason: string) => void): ClosableLink {
  let ws: WebSocket | null = null;
  let closed = false;
  let controller: AbortController | null = null;
  return {
    start({ onOpen, onMessage, onClose, onError }) {
      if (closed) return;
      const socket = new WebSocket(url);
      const ac = new AbortController();
      ws = socket;
      controller = ac;
      socket.binaryType = "arraybuffer";
      socket.addEventListener(
        "open",
        () => {
          if (!closed) onOpen();
        },
        { signal: ac.signal },
      );
      socket.addEventListener(
        "error",
        () => {
          if (!closed) onError("Wayland WebSocket error");
        },
        { signal: ac.signal },
      );
      socket.addEventListener(
        "message",
        (event: MessageEvent<unknown>) => {
          if (closed) return;
          if (event.data instanceof ArrayBuffer) {
            onMessage(event.data);
          }
        },
        { signal: ac.signal },
      );
      socket.addEventListener(
        "close",
        (event: CloseEvent) => {
          if (closed) return;
          const takenOver = event.code === 4000 || event.code === 4009;
          onClose({ takenOver });
          onSocketClose(event.code, event.reason);
        },
        { signal: ac.signal },
      );
    },
    send(bytes) {
      if (closed || !ws || ws.readyState !== WebSocket.OPEN) return;
      ws.send(bytes);
    },
    get bufferedAmount() {
      return ws ? ws.bufferedAmount : 0;
    },
    close() {
      closed = true;
      controller?.abort();
      controller = null;
      if (!ws) return;
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close();
      }
      ws = null;
    },
  };
}

function findPrimaryWindow(client: Wland) {
  const windows = client.view.windows();
  if (windows.length === 0) return undefined;
  const focusedKey = client.windows().find((entry) => entry.focused)?.key;
  return (focusedKey ? windows.find((win) => win.key === focusedKey) : undefined) ?? windows[windows.length - 1];
}

function applyCanvasAccessibility(client: Wland, container: HTMLElement, label: string): HTMLCanvasElement | null {
  const primary = findPrimaryWindow(client);
  const canvas =
    (primary ? client.view.canvas(primary.conn, primary.surface) : undefined) ?? container.querySelector("canvas");
  for (const existing of container.querySelectorAll("canvas[role='application']")) {
    if (existing !== canvas) {
      existing.removeAttribute("role");
      existing.removeAttribute("aria-label");
      existing.removeAttribute("aria-roledescription");
    }
  }
  if (canvas) {
    canvas.setAttribute("role", "application");
    canvas.setAttribute("aria-label", label);
    canvas.setAttribute("aria-roledescription", "remote browser");
  }
  return canvas;
}

/**
 * Native Wayland compositor display powered by `wland/client` (WASM).
 * Dynamically imports `wland/client` and `wland.wasm` inside an effect so they
 * stay SSR-safe and out of the main application bundle.
 */
export default function WaylandScreen({
  ref,
  url,
  driving,
  label,
  aspectRatio = 16 / 10,
  placeholder = "Connecting to Wayland display…",
  onStatus,
  onFallback,
}: WaylandScreenProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const clientRef = useRef<Wland | null>(null);
  const drivingRef = useRef(driving);
  const labelRef = useRef(label);
  const callbacksRef = useRef({ onStatus, onFallback });
  const [hasFrame, setHasFrame] = useState(false);
  const [hasCanvas, setHasCanvas] = useState(false);

  useEffect(() => {
    drivingRef.current = driving;
    labelRef.current = label;
    callbacksRef.current = { onStatus, onFallback };
  });

  // Update accessible label on the active Wayland canvas when title/control state changes.
  useEffect(() => {
    const client = clientRef.current;
    const container = containerRef.current;
    if (!client || !container) return;
    applyCanvasAccessibility(client, container, label);
  }, [label]);

  // Blur Wayland keyboard focus immediately whenever control is lost.
  useEffect(() => {
    if (!driving) {
      clientRef.current?.input.blur();
    }
  }, [driving]);

  useImperativeHandle(
    ref,
    () => ({
      async capturePng(): Promise<Blob | null> {
        const client = clientRef.current;
        if (!client) return null;
        const primary = findPrimaryWindow(client);
        if (!primary) return null;
        const pixels = client.view.readPixels(primary.conn, primary.surface);
        if (!pixels || pixels.width <= 0 || pixels.height <= 0 || pixels.data.length === 0) return null;
        const { width, height, data } = pixels;
        const rgba = new Uint8ClampedArray(width * height * 4);
        const rowBytes = width * 4;
        if (client.view.webgl) {
          // WebGL readPixels returns rows bottom-up; flip vertically for top-down ImageData.
          for (let y = 0; y < height; y++) {
            const srcOffset = (height - 1 - y) * rowBytes;
            const dstOffset = y * rowBytes;
            rgba.set(data.subarray(srcOffset, srcOffset + rowBytes), dstOffset);
          }
        } else {
          rgba.set(data.subarray(0, rgba.length));
        }
        const offscreen = document.createElement("canvas");
        offscreen.width = width;
        offscreen.height = height;
        const ctx = offscreen.getContext("2d");
        if (!ctx) return null;
        ctx.putImageData(new ImageData(rgba, width, height), 0, 0);
        return await new Promise<Blob | null>((resolve) => {
          offscreen.toBlob((blob) => resolve(blob), "image/png");
        });
      },
    }),
    [],
  );

  useEffect(() => {
    if (typeof window === "undefined" || !url) return;
    const container = containerRef.current;
    if (!container) return;

    let cancelled = false;
    let instance: Wland | null = null;
    let committed = false;
    let fallbackSent = false;
    const maximizedKeys = new Set<string>();

    setHasFrame(false);
    setHasCanvas(false);
    callbacksRef.current.onStatus?.("connecting");

    const triggerFallback = (reason: string) => {
      if (cancelled || fallbackSent) return;
      fallbackSent = true;
      callbacksRef.current.onStatus?.("fallback", reason);
      callbacksRef.current.onFallback?.(reason);
    };

    const syncWindows = (client: Wland) => {
      if (cancelled) return;
      const entries = client.windows();
      for (const win of entries) {
        if (!win.maximized && !win.fullscreen && !win.minimized && !maximizedKeys.has(win.key)) {
          maximizedKeys.add(win.key);
          win.setMaximized(true);
        }
      }
      const activeKeys = new Set(entries.map((entry) => entry.key));
      for (const key of maximizedKeys) {
        if (!activeKeys.has(key)) maximizedKeys.delete(key);
      }
      const canvas = applyCanvasAccessibility(client, container, labelRef.current);
      setHasCanvas(canvas !== null);
    };

    // With autoFocus disabled, focus the clicked toplevel on pointerdown only while driving
    // so new windows never steal focus from the toolbar or address bar.
    const onPointerDown = (event: PointerEvent) => {
      if (!drivingRef.current || !instance) return;
      const surface = instance.view.surfaceOf(event.target);
      if (!surface) return;
      instance.input.focus(surface.conn, surface.root);
    };
    container.addEventListener("pointerdown", onPointerDown);

    const start = async () => {
      try {
        const [{ createWland }, { default: wasmUrl }] = await Promise.all([
          import("wland/client"),
          import("wland/wland.wasm?url"),
        ]);
        if (cancelled) return;

        const link = createSessionWsLink(url, (code, reason) => {
          if (cancelled) return;
          if (code === 1000) {
            callbacksRef.current.onStatus?.("closed", reason || undefined);
            return;
          }
          triggerFallback(closeReason(code, reason));
        });

        const client = await createWland({
          container,
          link,
          wasm: wasmUrl,
          reconnect: false,
          decorations: "server",
          browserFullscreen: false,
          autoFocus: false,
          shortcuts: { keys: false, drag: false },
          onWindowsChange: () => {
            if (instance) syncWindows(instance);
          },
          onEvent: (event: WlandEvent) => {
            if (cancelled) return;
            if (event.type === "commit" && event.width > 0 && event.height > 0) {
              if (!committed) {
                committed = true;
                setHasFrame(true);
                callbacksRef.current.onStatus?.("connected");
                if (instance) syncWindows(instance);
              }
            } else if (event.type === "close" && event.takenOver) {
              triggerFallback("Another viewer took over the Wayland display");
            }
          },
        });

        if (cancelled) {
          client.dispose();
          return;
        }

        instance = client;
        clientRef.current = client;
        if (!drivingRef.current) {
          client.input.blur();
        }
        syncWindows(client);
      } catch (error) {
        const message = error instanceof Error ? error.message : "Failed to initialize Wayland display";
        triggerFallback(message);
      }
    };

    void start();

    return () => {
      cancelled = true;
      container.removeEventListener("pointerdown", onPointerDown);
      if (instance) {
        instance.dispose();
        instance = null;
      }
      clientRef.current = null;
    };
  }, [url]);

  return (
    <div
      role={hasCanvas ? undefined : "application"}
      aria-label={hasCanvas ? undefined : label}
      aria-roledescription={hasCanvas ? undefined : "remote browser"}
      aria-busy={!hasFrame || undefined}
      className="relative mx-auto w-full overflow-hidden rounded-lg border bg-sunken"
      style={{ aspectRatio, maxWidth: `calc(70vh * ${aspectRatio})` }}
    >
      <div ref={containerRef} inert={!driving} className="relative size-full overflow-hidden bg-black" />
      {!hasFrame && (
        <p className="pointer-events-none absolute inset-0 flex items-center justify-center bg-sunken px-6 text-center text-muted-foreground">
          {placeholder}
        </p>
      )}
      {!driving && <div className="absolute inset-0 z-[9999]" aria-hidden="true" />}
    </div>
  );
}
