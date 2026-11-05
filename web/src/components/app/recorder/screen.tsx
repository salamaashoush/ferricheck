import { useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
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
import type { Offered, View } from "#/components/app/recorder/socket";
import { Check } from "lucide-react";
import { Command as OptionList, CommandEmpty, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Popover, PopoverAnchor, PopoverContent } from "#/components/ui/popover";

/** Past this many options a dropdown's list can be searched. */
const SEARCHABLE = 8;

/** How long a resize settles before the runner is told the new size. */
const VIEW_SETTLE_MS = 250;

const deviceSize = (element: Element): View => {
  const box = element.getBoundingClientRect();
  return {
    width: Math.round(box.width * window.devicePixelRatio),
    height: Math.round(box.height * window.devicePixelRatio),
  };
};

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
  onView,
  picker,
  onPickerClose,
  enabled,
  label,
  placeholder,
}: {
  ref: Ref<ScreenHandle>;
  send: (command: Command) => void;
  /** The device pixels the frames are drawn at, and 0 by 0 once they no longer are. */
  onView: (view: View) => void;
  /** A dropdown the person pressed on, whose list the page cannot show here. */
  picker?: Offered;
  onPickerClose: () => void;
  enabled: boolean;
  label: string;
  placeholder: string;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const frame = useRef<HTMLDivElement>(null);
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

  // Measured before the socket opens, so its first frames are this size.
  useLayoutEffect(() => {
    const element = frame.current;
    if (!element) return;
    onView(deviceSize(element));
    let timer: ReturnType<typeof setTimeout> | undefined;
    const observer = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(() => onView(deviceSize(element)), VIEW_SETTLE_MS);
    });
    observer.observe(element);
    return () => {
      clearTimeout(timer);
      observer.disconnect();
      onView({ width: 0, height: 0 });
    };
  }, [onView]);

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
      ref={frame}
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
      {viewport && enabled && picker && (
        <Picker
          key={picker.offer}
          picker={picker}
          viewport={viewport}
          onPick={(index) => send({ type: "pick", index })}
          onClose={() => {
            onPickerClose();
            canvas.current?.focus();
          }}
        />
      )}
    </div>
  );
}

/**
 * A dropdown's options, over the select on the frame, as the browser's own
 * list would open there.
 */
function Picker({
  picker,
  viewport,
  onPick,
  onClose,
}: {
  picker: Offered;
  viewport: Viewport;
  onPick: (index: number) => void;
  onClose: () => void;
}) {
  const percent = (value: number, of: number) => `${(value / of) * 100}%`;
  const chosen = picker.options.findIndex((option) => option.selected);
  return (
    <Popover open onOpenChange={(open) => !open && onClose()}>
      <PopoverAnchor
        className="pointer-events-none absolute"
        style={{
          left: percent(picker.x, viewport.width),
          top: percent(picker.y, viewport.height),
          width: percent(picker.width, viewport.width),
          height: percent(picker.height, viewport.height),
        }}
      />
      <PopoverContent align="start" className="w-auto min-w-48 p-0">
        <OptionList label="Options" defaultValue={chosen >= 0 ? String(chosen) : undefined}>
          {picker.options.length > SEARCHABLE && <CommandInput placeholder="Find an option…" />}
          <CommandList>
            <CommandEmpty>No option matches.</CommandEmpty>
            {picker.options.map((option, index) => (
              <CommandItem
                key={index}
                value={String(index)}
                keywords={[option.label]}
                disabled={option.disabled}
                onSelect={() => {
                  onPick(index);
                  onClose();
                }}
              >
                <Check className={cn("size-4", !option.selected && "invisible")} />
                {option.label || "\u00a0"}
              </CommandItem>
            ))}
          </CommandList>
        </OptionList>
      </PopoverContent>
    </Popover>
  );
}
