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

/** Whether a DOM key name is one of the held modifier keys tracked across blur. */
export function isModifierKey(key: string): boolean {
  return MODIFIERS.has(key);
}

/** Whether the person's own computer is a Mac, whose shortcuts take Meta. */
const onMac = () => typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

/**
 * A modifier as the remote browser is to take it: the person's shortcut
 * modifier (Meta on a Mac, Control elsewhere) is the browser platform's,
 * so a shortcut does there what it does here, whatever either runs on.
 */
export function remoteKey(key: string, mac = onMac()): string {
  return key === (mac ? "Meta" : "Control") ? "ControlOrMeta" : key;
}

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
  if (MODIFIERS.has(event.key) || SPECIAL.has(event.key)) return [{ type: "key_down", key: remoteKey(event.key) }];
  if (!isCharacter(event.key)) return null;
  return isShortcut(event) ? [{ type: "key_down", key: event.key }] : [{ type: "insert_text", text: event.key }];
}

/** The release of a key `keyDown` sent as a press; inserted text has none. */
export function keyUp(event: Key): Command[] | null {
  if (event.isComposing || isPaste(event)) return null;
  if (MODIFIERS.has(event.key) || SPECIAL.has(event.key)) return [{ type: "key_up", key: remoteKey(event.key) }];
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

/** Rounds a CSS-pixel coordinate or delta to 0.5px precision for compact payloads. */
export function roundCoord(value: number): number {
  const rounded = Math.round(value * 2) / 2;
  return rounded === 0 ? 0 : rounded;
}

/** The viewport from a binary frame's 8-byte header, without allocating a Blob. */
export function readFrameViewport(message: ArrayBuffer): Viewport | null {
  if (message.byteLength < 8) return null;
  const header = new DataView(message, 0, 8);
  const width = header.getUint32(0);
  const height = header.getUint32(4);
  if (width === 0 || height === 0) return null;
  return { width, height };
}

export type ImageMime = "image/png" | "image/webp" | "image/jpeg";

/** Sniffs an encoded frame's MIME type from its leading magic bytes (PNG, WebP, or JPEG fallback). */
export function sniffImageMime(bytes: Uint8Array): ImageMime {
  if (bytes.byteLength >= 4) {
    if (bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) return "image/png";
    if (bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46) return "image/webp";
  }
  return "image/jpeg";
}

/** The viewport and encoded image of a binary frame message: an 8-byte header
 * of two big-endian 32-bit numbers, width then height, then the image bytes
 * (JPEG, lossless PNG settle frame, or WebP). */
export function readFrame(message: ArrayBuffer): { viewport: Viewport; jpeg: Blob } | null {
  if (message.byteLength <= 8) return null;
  const header = new DataView(message, 0, 8);
  const payload = new Uint8Array(message, 8);
  return {
    viewport: { width: header.getUint32(0), height: header.getUint32(4) },
    jpeg: new Blob([payload], { type: sniffImageMime(payload) }),
  };
}
