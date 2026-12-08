import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import type { Ref, RefObject } from "react";
import { cn } from "cn";
import {
  ClickCounter,
  buttonOf,
  isModifierKey,
  keyDown,
  keyUp,
  readFrame,
  roundCoord,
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

/** Cap DPR at 2× so Retina displays stay crisp without 3×/4× JPEG bloat. */
const MAX_DPR = 2;

/** 60Hz cap for coalesced pointermove and wheel commands. */
const INPUT_COALESCE_MS = 16;

/** Maximum age of a cached canvas DOMRect before re-measuring during hover/wheel. */
const RECT_TTL_MS = 250;

/** Minimum interval between imperative FPS/RTT badge updates (zero React re-renders). */
const STATS_UPDATE_MS = 500;
const FPS_WINDOW_MS = 1_000;

const deviceSize = (element: Element): View => {
  const box = element.getBoundingClientRect();
  const dpr = Math.min(window.devicePixelRatio || 1, MAX_DPR);
  return {
    width: Math.round(box.width * dpr),
    height: Math.round(box.height * dpr),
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
  rttMsRef,
  onViewportChange,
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
  /** Imperative WebSocket round-trip latency ref in ms, read without React re-renders. */
  rttMsRef?: RefObject<number | null>;
  /** Called only when the painted frame's CSS viewport dimensions actually change. */
  onViewportChange?: (viewport: Viewport) => void;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const imeInput = useRef<HTMLTextAreaElement>(null);
  const frame = useRef<HTMLDivElement>(null);
  const statsRef = useRef<HTMLSpanElement>(null);
  const [viewport, setViewport] = useState<Viewport>();
  const current = useRef<Viewport | undefined>(undefined);
  const decoding = useRef(false);
  const pending = useRef<ArrayBuffer | null>(null);
  const ctxRef = useRef<CanvasRenderingContext2D | null>(null);
  const ctxCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const rectRef = useRef<DOMRect | null>(null);
  const rectAtRef = useRef(0);
  const frameTimesRef = useRef<number[]>([]);
  const lastStatsUpdateRef = useRef(0);
  const heldModifiersRef = useRef<Set<string>>(new Set());
  const rttMsPropRef = useRef(rttMsRef);
  const onViewportChangeRef = useRef(onViewportChange);
  useEffect(() => {
    rttMsPropRef.current = rttMsRef;
    onViewportChangeRef.current = onViewportChange;
  });

  const updateStats = useCallback((now: number) => {
    const times = frameTimesRef.current;
    const cutoff = now - FPS_WINDOW_MS;
    let firstValid = 0;
    while (firstValid < times.length && (times[firstValid] ?? Infinity) < cutoff) firstValid++;
    if (firstValid > 0) times.splice(0, firstValid);
    lastStatsUpdateRef.current = now;
    const badge = statsRef.current;
    if (!badge) return;
    const fps = times.length;
    const rtt = rttMsPropRef.current?.current ?? null;
    badge.textContent = rtt !== null ? `${fps} fps · ${rtt} ms` : `${fps} fps`;
    badge.hidden = false;
  }, []);

  useEffect(() => {
    if (!viewport) return;
    updateStats(performance.now());
    const interval = setInterval(() => updateStats(performance.now()), STATS_UPDATE_MS);
    return () => clearInterval(interval);
  }, [viewport, updateStats]);

  useImperativeHandle(ref, () => {
    const getContext = (target: HTMLCanvasElement, reset = false): CanvasRenderingContext2D | null => {
      let created = false;
      if (ctxCanvasRef.current !== target || !ctxRef.current) {
        ctxCanvasRef.current = target;
        ctxRef.current = target.getContext("2d", { alpha: false, desynchronized: true });
        created = true;
      }
      const ctx = ctxRef.current;
      if (ctx && (created || reset)) {
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = "high";
      }
      return ctx;
    };

    const runDecodeLoop = async () => {
      decoding.current = true;
      try {
        while (pending.current !== null) {
          const message = pending.current;
          pending.current = null;
          const parsed = readFrame(message);
          const target = canvas.current;
          if (!parsed || !target) continue;
          let bitmap: ImageBitmap | null = null;
          try {
            bitmap = await createImageBitmap(parsed.jpeg);
            const liveTarget = canvas.current;
            if (!liveTarget) continue;
            const resized = liveTarget.width !== bitmap.width || liveTarget.height !== bitmap.height;
            if (resized) {
              liveTarget.width = bitmap.width;
              liveTarget.height = bitmap.height;
            }
            getContext(liveTarget, resized)?.drawImage(bitmap, 0, 0);
            const now = performance.now();
            frameTimesRef.current.push(now);
            if (now - lastStatsUpdateRef.current >= STATS_UPDATE_MS) {
              updateStats(now);
            }
            const seen = current.current;
            if (!seen || seen.width !== parsed.viewport.width || seen.height !== parsed.viewport.height) {
              current.current = parsed.viewport;
              rectRef.current = null;
              rectAtRef.current = 0;
              setViewport(parsed.viewport);
              onViewportChangeRef.current?.(parsed.viewport);
            }
          } catch {
            // Corrupt JPEG or detached canvas: skip frame without wedging the decode loop.
          } finally {
            bitmap?.close();
          }
        }
      } finally {
        decoding.current = false;
        if (pending.current !== null) void runDecodeLoop();
      }
    };

    return {
      frame: (message) => {
        pending.current = message;
        if (!decoding.current) void runDecodeLoop();
      },
    };
  }, [updateStats]);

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

  // Cache canvas DOMRect so pointermove never forces synchronous layout.
  useEffect(() => {
    const target = canvas.current;
    if (!target) return;
    const invalidateRect = () => {
      rectRef.current = null;
      rectAtRef.current = 0;
    };
    const rectObserver = new ResizeObserver(() => {
      const measured = target.getBoundingClientRect();
      if (measured.width > 0 && measured.height > 0) {
        rectRef.current = measured;
        rectAtRef.current = performance.now();
      } else {
        invalidateRect();
      }
    });
    rectObserver.observe(target);
    window.addEventListener("resize", invalidateRect, { passive: true });
    window.addEventListener("scroll", invalidateRect, { capture: true, passive: true });
    document.addEventListener("fullscreenchange", invalidateRect);
    return () => {
      rectObserver.disconnect();
      window.removeEventListener("resize", invalidateRect);
      window.removeEventListener("scroll", invalidateRect, { capture: true });
      document.removeEventListener("fullscreenchange", invalidateRect);
      invalidateRect();
    };
  }, []);

  useEffect(() => {
    const target = canvas.current;
    const ime = imeInput.current;
    if (!target || !enabled) return;

    const refreshRect = (): DOMRect => {
      const measured = target.getBoundingClientRect();
      if (measured.width > 0 && measured.height > 0) {
        rectRef.current = measured;
        rectAtRef.current = performance.now();
      } else {
        rectRef.current = null;
        rectAtRef.current = 0;
      }
      return measured;
    };

    const getRect = (): DOMRect => {
      const cached = rectRef.current;
      if (cached && cached.width > 0 && cached.height > 0 && performance.now() - rectAtRef.current <= RECT_TTL_MS) {
        return cached;
      }
      return refreshRect();
    };

    const at = (event: { clientX: number; clientY: number }): { x: number; y: number } | null => {
      if (!current.current) return null;
      const rect = getRect();
      if (rect.width === 0 || rect.height === 0) return null;
      const point = toPage(event, rect, current.current);
      return { x: roundCoord(point.x), y: roundCoord(point.y) };
    };

    const clicks = new ClickCounter();
    let pendingMove: { x: number; y: number } | null = null;
    let lastSentMove: { x: number; y: number } | null = null;
    let lastMoveSentAt = 0;
    let moveTimer: ReturnType<typeof setTimeout> | undefined;

    let pendingWheel: { x: number; y: number; deltaX: number; deltaY: number } | null = null;
    let lastWheelSentAt = 0;
    let wheelTimer: ReturnType<typeof setTimeout> | undefined;

    let composing = false;

    const flushMove = () => {
      if (moveTimer !== undefined) {
        clearTimeout(moveTimer);
        moveTimer = undefined;
      }
      const next = pendingMove;
      pendingMove = null;
      if (!next) return;
      if (lastSentMove && lastSentMove.x === next.x && lastSentMove.y === next.y) return;
      lastSentMove = next;
      lastMoveSentAt = performance.now();
      send({ type: "mouse_move", x: next.x, y: next.y });
    };

    const flushWheel = () => {
      if (wheelTimer !== undefined) {
        clearTimeout(wheelTimer);
        wheelTimer = undefined;
      }
      const next = pendingWheel;
      pendingWheel = null;
      if (!next) return;
      const deltaX = roundCoord(next.deltaX);
      const deltaY = roundCoord(next.deltaY);
      if (deltaX === 0 && deltaY === 0) return;
      lastWheelSentAt = performance.now();
      send({ type: "mouse_wheel", x: next.x, y: next.y, deltaX, deltaY });
    };

    const flushInput = () => {
      flushMove();
      flushWheel();
    };

    const releaseModifiers = () => {
      if (heldModifiersRef.current.size === 0) return;
      flushInput();
      for (const key of heldModifiersRef.current) {
        send({ type: "key_up", key });
      }
      heldModifiersRef.current.clear();
    };

    const onEnter = () => {
      refreshRect();
    };

    const onMove = (event: PointerEvent) => {
      const point = at(event);
      if (!point) return;
      pendingMove = point;
      if (moveTimer !== undefined) return;
      const elapsed = performance.now() - lastMoveSentAt;
      if (elapsed >= INPUT_COALESCE_MS) {
        flushMove();
      } else {
        moveTimer = setTimeout(flushMove, INPUT_COALESCE_MS - elapsed);
      }
    };

    const onDown = (event: PointerEvent) => {
      const rect = refreshRect();
      const point = at(event);
      if (!point) return;
      if (ime) {
        const left = Math.min(Math.max(event.clientX - rect.left, 0), Math.max(0, rect.width - 1));
        const top = Math.min(Math.max(event.clientY - rect.top, 0), Math.max(0, rect.height - 1));
        ime.style.left = `${left}px`;
        ime.style.top = `${top}px`;
        ime.focus({ preventScroll: true });
      } else {
        target.focus({ preventScroll: true });
      }
      target.setPointerCapture(event.pointerId);
      flushInput();
      lastSentMove = point;
      const clickCount = clicks.press(event.timeStamp, point.x, point.y, event.button);
      send({ type: "mouse_down", ...point, button: buttonOf(event.button), clickCount });
    };

    const onMouseDown = (event: MouseEvent) => {
      // Prevent default mousedown focus from moving focus off the IME textarea back onto <canvas>.
      event.preventDefault();
    };

    const onUp = (event: PointerEvent) => {
      const point = at(event);
      if (!point) return;
      flushInput();
      lastSentMove = point;
      send({ type: "mouse_up", ...point, button: buttonOf(event.button), clickCount: clicks.current });
    };

    const onWheel = (event: WheelEvent) => {
      const point = at(event);
      if (!point || !current.current) return;
      event.preventDefault();
      const { deltaX, deltaY } = wheelPixels(event, current.current);
      if (pendingWheel) {
        pendingWheel.x = point.x;
        pendingWheel.y = point.y;
        pendingWheel.deltaX += deltaX;
        pendingWheel.deltaY += deltaY;
      } else {
        pendingWheel = { x: point.x, y: point.y, deltaX, deltaY };
      }
      if (wheelTimer !== undefined) return;
      const elapsed = performance.now() - lastWheelSentAt;
      if (elapsed >= INPUT_COALESCE_MS) {
        flushWheel();
      } else {
        wheelTimer = setTimeout(flushWheel, INPUT_COALESCE_MS - elapsed);
      }
    };

    const forward = (commands: Command[] | null, event: KeyboardEvent) => {
      if (!commands) return;
      event.preventDefault();
      flushInput();
      for (const command of commands) {
        if (command.type === "key_down" && isModifierKey(event.key)) {
          heldModifiersRef.current.add(command.key);
        } else if (command.type === "key_up") {
          heldModifiersRef.current.delete(command.key);
        }
        send(command);
      }
    };

    const onKeyDown = (event: KeyboardEvent) => {
      if (composing || event.isComposing || event.key === "Process") return;
      forward(keyDown(event), event);
    };

    const onKeyUp = (event: KeyboardEvent) => {
      if (composing || event.isComposing || event.key === "Process") return;
      forward(keyUp(event), event);
    };

    const onCompositionStart = () => {
      composing = true;
    };

    const onCompositionEnd = (event: CompositionEvent) => {
      composing = false;
      if (ime) ime.value = "";
      if (!event.data) return;
      flushInput();
      send({ type: "insert_text", text: event.data });
    };

    const onInput = (event: Event) => {
      if (!ime) return;
      const inputEvent = event as InputEvent;
      if (composing || inputEvent.isComposing) return;
      const text = ime.value;
      ime.value = "";
      if (!text || inputEvent.inputType === "insertCompositionText") return;
      flushInput();
      send({ type: "insert_text", text });
    };

    const onPaste = (event: ClipboardEvent) => {
      const text = event.clipboardData?.getData("text/plain");
      if (!text) return;
      event.preventDefault();
      flushInput();
      send({ type: "insert_text", text });
    };

    const onBlur = (event: Event) => {
      const related = event instanceof FocusEvent ? event.relatedTarget : null;
      if (related !== null && (related === target || related === ime)) return;
      composing = false;
      if (ime) ime.value = "";
      releaseModifiers();
    };

    const onContextMenu = (event: MouseEvent) => event.preventDefault();

    target.addEventListener("pointerenter", onEnter);
    target.addEventListener("pointermove", onMove);
    target.addEventListener("pointerdown", onDown);
    target.addEventListener("mousedown", onMouseDown);
    target.addEventListener("pointerup", onUp);
    target.addEventListener("wheel", onWheel, { passive: false });
    target.addEventListener("keydown", onKeyDown);
    target.addEventListener("keyup", onKeyUp);
    target.addEventListener("compositionstart", onCompositionStart);
    target.addEventListener("compositionend", onCompositionEnd);
    target.addEventListener("paste", onPaste);
    target.addEventListener("blur", onBlur);
    target.addEventListener("contextmenu", onContextMenu);
    if (ime) {
      ime.addEventListener("keydown", onKeyDown);
      ime.addEventListener("keyup", onKeyUp);
      ime.addEventListener("compositionstart", onCompositionStart);
      ime.addEventListener("compositionend", onCompositionEnd);
      ime.addEventListener("input", onInput);
      ime.addEventListener("paste", onPaste);
      ime.addEventListener("blur", onBlur);
    }
    window.addEventListener("blur", onBlur);
    return () => {
      if (moveTimer !== undefined) clearTimeout(moveTimer);
      if (wheelTimer !== undefined) clearTimeout(wheelTimer);
      if (ime) ime.value = "";
      releaseModifiers();
      target.removeEventListener("pointerenter", onEnter);
      target.removeEventListener("pointermove", onMove);
      target.removeEventListener("pointerdown", onDown);
      target.removeEventListener("mousedown", onMouseDown);
      target.removeEventListener("pointerup", onUp);
      target.removeEventListener("wheel", onWheel);
      target.removeEventListener("keydown", onKeyDown);
      target.removeEventListener("keyup", onKeyUp);
      target.removeEventListener("compositionstart", onCompositionStart);
      target.removeEventListener("compositionend", onCompositionEnd);
      target.removeEventListener("paste", onPaste);
      target.removeEventListener("blur", onBlur);
      target.removeEventListener("contextmenu", onContextMenu);
      if (ime) {
        ime.removeEventListener("keydown", onKeyDown);
        ime.removeEventListener("keyup", onKeyUp);
        ime.removeEventListener("compositionstart", onCompositionStart);
        ime.removeEventListener("compositionend", onCompositionEnd);
        ime.removeEventListener("input", onInput);
        ime.removeEventListener("paste", onPaste);
        ime.removeEventListener("blur", onBlur);
      }
      window.removeEventListener("blur", onBlur);
    };
  }, [enabled, send]);

  const ratio = viewport ? viewport.width / viewport.height : 16 / 10;
  return (
    <div
      ref={frame}
      className="relative mx-auto w-full overflow-hidden rounded-lg border bg-sunken"
      style={{ aspectRatio: ratio, maxWidth: `calc(70vh * ${ratio})` }}
    >
      <textarea
        ref={imeInput}
        disabled={!enabled}
        tabIndex={-1}
        aria-label="Remote browser keyboard input"
        autoComplete="off"
        autoCorrect="off"
        autoCapitalize="off"
        spellCheck={false}
        className="pointer-events-none absolute top-0 left-0 size-px resize-none overflow-hidden border-0 p-0 opacity-0"
      />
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
      {viewport && (
        <span
          ref={statsRef}
          aria-hidden
          hidden
          className="pointer-events-none absolute right-2 bottom-2 rounded-md border bg-card/85 px-1.5 py-0.5 font-mono text-[11px] leading-none text-muted-foreground tabular-nums backdrop-blur-xs select-none"
        />
      )}
      {viewport && enabled && picker && (
        <Picker
          key={picker.offer}
          picker={picker}
          viewport={viewport}
          onPick={(index) => send({ type: "pick", index })}
          onClose={() => {
            onPickerClose();
            (imeInput.current ?? canvas.current)?.focus({ preventScroll: true });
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
