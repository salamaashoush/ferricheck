import type { Schemas } from "#/api/client";

export type Command = Schemas["RecorderCommand"];
export type Viewport = { width: number; height: number };

/** Keys that do something besides typing a character, sent as key presses. */
const SPECIAL = new Set([
  "Enter",
  "Tab",
  "Backspace",
  "Delete",
  "Escape",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

const MODIFIERS = new Set(["Shift", "Control", "Alt", "Meta"]);

type Key = { key: string; ctrlKey: boolean; metaKey: boolean; isComposing?: boolean };

const isCharacter = (key: string) => [...key].length === 1;
const isShortcut = (event: Key) => event.ctrlKey || event.metaKey;

/** Whether the shortcut pastes: left to the browser, whose paste event carries the text. */
export function isPaste(event: Key): boolean {
  return isShortcut(event) && event.key.toLowerCase() === "v";
}

/**
 * The commands a key press becomes, or `null` for one the page should not
 * get. A character typed on its own is inserted as text, as an input method
 * would; with Control or Meta held it is a key press, so shortcuts reach the
 * page.
 */
export function keyDown(event: Key): Command[] | null {
  if (event.isComposing || isPaste(event)) return null;
  if (MODIFIERS.has(event.key) || SPECIAL.has(event.key)) return [{ type: "key_down", key: event.key }];
  if (!isCharacter(event.key)) return null;
  return isShortcut(event) ? [{ type: "key_down", key: event.key }] : [{ type: "insert_text", text: event.key }];
}

/** The release of a key `keyDown` sent as a press; inserted text has none. */
export function keyUp(event: Key): Command[] | null {
  if (event.isComposing || isPaste(event)) return null;
  if (MODIFIERS.has(event.key) || SPECIAL.has(event.key)) return [{ type: "key_up", key: event.key }];
  return isCharacter(event.key) && isShortcut(event) ? [{ type: "key_up", key: event.key }] : null;
}

/** A point on the element, in the page's CSS pixels. */
export function toPage(
  point: { clientX: number; clientY: number },
  rect: { left: number; top: number; width: number; height: number },
  viewport: Viewport,
): { x: number; y: number } {
  const clamp = (value: number, max: number) => Math.min(Math.max(value, 0), max);
  return {
    x: clamp(((point.clientX - rect.left) / rect.width) * viewport.width, viewport.width),
    y: clamp(((point.clientY - rect.top) / rect.height) * viewport.height, viewport.height),
  };
}

const BUTTONS = ["left", "middle", "right"] as const;

export function buttonOf(button: number): Schemas["MouseButton"] {
  return BUTTONS[button] ?? "left";
}

/** A wheel's deltas in pixels, whatever unit the event reported them in. */
export function wheelPixels(
  event: { deltaX: number; deltaY: number; deltaMode: number },
  viewport: Viewport,
): { deltaX: number; deltaY: number } {
  const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? viewport.height : 1;
  return { deltaX: event.deltaX * scale, deltaY: event.deltaY * scale };
}

/** Within this long and this close, a press continues a run of clicks. */
const CLICK_WINDOW_MS = 500;
const CLICK_SLOP_PX = 5;

/**
 * Counts presses into runs of clicks, so the page sees a double click as a
 * second press with a click count of 2. Pointer events report no count of
 * their own.
 */
export class ClickCounter {
  private last: { at: number; x: number; y: number; button: number; count: number } | undefined;

  press(at: number, x: number, y: number, button: number): number {
    const last = this.last;
    const continues =
      last !== undefined &&
      last.button === button &&
      at - last.at <= CLICK_WINDOW_MS &&
      Math.hypot(x - last.x, y - last.y) <= CLICK_SLOP_PX;
    const count = continues ? Math.min(last.count + 1, 3) : 1;
    this.last = { at, x, y, button, count };
    return count;
  }

  /** The count of the press a release ends. */
  get current(): number {
    return this.last?.count ?? 1;
  }
}

/** The viewport and JPEG of a binary frame message: an 8-byte header of two
 * big-endian 32-bit numbers, width then height, then the image. */
export function readFrame(message: ArrayBuffer): { viewport: Viewport; jpeg: Blob } | null {
  if (message.byteLength <= 8) return null;
  const header = new DataView(message, 0, 8);
  return {
    viewport: { width: header.getUint32(0), height: header.getUint32(4) },
    jpeg: new Blob([new Uint8Array(message, 8)], { type: "image/jpeg" }),
  };
}
