import { useEffect, useImperativeHandle, useRef, useState } from "react";
import type { Ref } from "react";
import { cn } from "cn";
import {
  ClickCounter,
  buttonOf,
  keyDown,
  keyUp,
  readFrame,
  toPage,
  wheelPixels,
} from "#/components/app/recorder/input";
import type { Command, Viewport } from "#/components/app/recorder/input";

export type ScreenHandle = { frame: (message: ArrayBuffer) => void };

/**
 * The remote page: the newest frame drawn to fit, and the person's mouse,
 * wheel and keyboard sent back in the page's CSS pixels. Frames that arrive
 * while one is still decoding replace each other, so a slow machine shows
 * fewer frames rather than older ones.
 */
export function Screen({
  ref,
  send,
  enabled,
  label,
  placeholder,
}: {
  ref: Ref<ScreenHandle>;
  send: (command: Command) => void;
  enabled: boolean;
  label: string;
  placeholder: string;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [viewport, setViewport] = useState<Viewport>();
  const current = useRef<Viewport | undefined>(undefined);
  const decoding = useRef(false);
  const pending = useRef<ArrayBuffer | null>(null);

  useImperativeHandle(ref, () => {
    const draw = async (message: ArrayBuffer) => {
      const frame = readFrame(message);
      const target = canvas.current;
      if (!frame || !target) return;
      const bitmap = await createImageBitmap(frame.jpeg).catch(() => null);
      if (!bitmap) return;
      if (target.width !== bitmap.width || target.height !== bitmap.height) {
        target.width = bitmap.width;
        target.height = bitmap.height;
      }
      target.getContext("2d")?.drawImage(bitmap, 0, 0);
      bitmap.close();
      const seen = current.current;
      if (!seen || seen.width !== frame.viewport.width || seen.height !== frame.viewport.height) {
        current.current = frame.viewport;
        setViewport(frame.viewport);
      }
    };
    const next = async (message: ArrayBuffer) => {
      decoding.current = true;
      await draw(message);
      const queued = pending.current;
      pending.current = null;
      if (queued) await next(queued);
      else decoding.current = false;
    };
    return {
      frame: (message) => {
        if (decoding.current) pending.current = message;
        else void next(message);
      },
    };
  }, []);

  useEffect(() => {
    const target = canvas.current;
    if (!target || !enabled) return;
    const at = (event: { clientX: number; clientY: number }) =>
      current.current ? toPage(event, target.getBoundingClientRect(), current.current) : null;
    const clicks = new ClickCounter();
    let move: { x: number; y: number } | null = null;
    let frame = 0;
    const flushMove = () => {
      frame = 0;
      if (move) send({ type: "mouse_move", ...move });
      move = null;
    };
    const onMove = (event: PointerEvent) => {
      move = at(event);
      if (move && !frame) frame = requestAnimationFrame(flushMove);
    };
    const onDown = (event: PointerEvent) => {
      const point = at(event);
      if (!point) return;
      target.focus();
      target.setPointerCapture(event.pointerId);
      flushMove();
      const clickCount = clicks.press(event.timeStamp, point.x, point.y, event.button);
      send({ type: "mouse_down", ...point, button: buttonOf(event.button), clickCount });
    };
    const onUp = (event: PointerEvent) => {
      const point = at(event);
      if (!point) return;
      flushMove();
      send({ type: "mouse_up", ...point, button: buttonOf(event.button), clickCount: clicks.current });
    };
    const onWheel = (event: WheelEvent) => {
      const point = at(event);
      if (!point || !current.current) return;
      event.preventDefault();
      send({ type: "mouse_wheel", ...point, ...wheelPixels(event, current.current) });
    };
    const forward = (commands: Command[] | null, event: KeyboardEvent) => {
      if (!commands) return;
      event.preventDefault();
      for (const command of commands) send(command);
    };
    const onKeyDown = (event: KeyboardEvent) => forward(keyDown(event), event);
    const onKeyUp = (event: KeyboardEvent) => forward(keyUp(event), event);
    const onPaste = (event: ClipboardEvent) => {
      const text = event.clipboardData?.getData("text/plain");
      if (!text) return;
      event.preventDefault();
      send({ type: "insert_text", text });
    };
    const onContextMenu = (event: MouseEvent) => event.preventDefault();
    target.addEventListener("pointermove", onMove);
    target.addEventListener("pointerdown", onDown);
    target.addEventListener("pointerup", onUp);
    target.addEventListener("wheel", onWheel, { passive: false });
    target.addEventListener("keydown", onKeyDown);
    target.addEventListener("keyup", onKeyUp);
    target.addEventListener("paste", onPaste);
    target.addEventListener("contextmenu", onContextMenu);
    return () => {
      if (frame) cancelAnimationFrame(frame);
      target.removeEventListener("pointermove", onMove);
      target.removeEventListener("pointerdown", onDown);
      target.removeEventListener("pointerup", onUp);
      target.removeEventListener("wheel", onWheel);
      target.removeEventListener("keydown", onKeyDown);
      target.removeEventListener("keyup", onKeyUp);
      target.removeEventListener("paste", onPaste);
      target.removeEventListener("contextmenu", onContextMenu);
    };
  }, [enabled, send]);

  const ratio = viewport ? viewport.width / viewport.height : 16 / 10;
  return (
    <div
      className="relative mx-auto w-full overflow-hidden rounded-lg border bg-sunken"
      style={{ aspectRatio: ratio, maxWidth: `calc(70vh * ${ratio})` }}
    >
      <canvas
        ref={canvas}
        tabIndex={enabled ? 0 : -1}
        role="application"
        aria-label={label}
        aria-roledescription="remote browser"
        className={cn(
          "block size-full touch-none outline-none select-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
          enabled ? "cursor-default" : "pointer-events-none",
          !viewport && "invisible",
        )}
      />
      {!viewport && (
        <p className="absolute inset-0 flex items-center justify-center px-6 text-center text-muted-foreground">
          {placeholder}
        </p>
      )}
    </div>
  );
}
