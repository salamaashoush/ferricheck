export type Size = { width: number; height: number };

/** Shared pan and zoom transform applied to every pane in a diff viewer. */
export type View = { scale: number; x: number; y: number };

export type Point2D = { x: number; y: number };

export type RgbaPixel = { r: number; g: number; b: number; a: number };

export type PixelDelta = {
  dr: number;
  dg: number;
  db: number;
  da: number;
  exact: boolean;
  maxChannelDelta: number;
};

export type GridGeometry = {
  left: number;
  top: number;
  width: number;
  height: number;
  cellSize: number;
  offsetX: number;
  offsetY: number;
};

export const MIN_SCALE = 0.05;
export const MAX_SCALE = 16;
export const ZOOM_STEP = 1.25;

/** Native pixel zoom presets exposed in the zoom toolbar (100% .. 1600%). */
export const ZOOM_PRESETS = [1, 2, 4, 8, 16] as const;

/** Zoom threshold at or above which `image-rendering: pixelated` is enabled. */
export const PIXELATED_THRESHOLD = 1;

/** Zoom threshold at or above which the 1px native pixel grid overlay is shown. */
export const PIXEL_GRID_THRESHOLD = 4;

/** Side length (in native pixels) of the square neighborhood shown in the loupe. */
export const LOUPE_GRID_SIZE = 9;

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function clampScale(scale: number): number {
  if (!Number.isFinite(scale)) return 1;
  return clamp(scale, MIN_SCALE, MAX_SCALE);
}

/** Whether images should render nearest-neighbor (`image-rendering: pixelated`). */
export function shouldPixelate(scale: number): boolean {
  return scale >= PIXELATED_THRESHOLD;
}

/** Whether the current zoom level is high enough to display the 1px pixel grid. */
export function isPixelGridEligible(scale: number): boolean {
  return scale >= PIXEL_GRID_THRESHOLD;
}

/** Whether the 1px pixel grid overlay should be rendered. */
export function isPixelGridVisible(scale: number, enabled: boolean, imageWidth: number, imageHeight: number): boolean {
  return enabled && isPixelGridEligible(scale) && imageWidth > 0 && imageHeight > 0;
}

/**
 * Scale that fits the image into a pane without upscaling past 100%.
 * When `containHeight` is true (e.g. fullscreen lightbox), fits both axes.
 */
export function computeFitScale(pane: Size, image: Size, containHeight = false): number {
  if (pane.width <= 0 || image.width <= 0) return 1;
  const widthFit = pane.width / image.width;
  if (containHeight && pane.height > 0 && image.height > 0) {
    return clampScale(Math.min(widthFit, pane.height / image.height, 1));
  }
  return clampScale(Math.min(widthFit, 1));
}

/**
 * Zooms from `current` to `targetScale` while keeping the image pixel under
 * `anchor` (in pane-local coordinates) stationary.
 */
export function zoomToScaleAt(current: View, targetScale: number, anchor: Point2D): View {
  const scale = clampScale(targetScale);
  const safeCurrent = current.scale > 0 ? current.scale : 1;
  const ratio = scale / safeCurrent;
  return {
    scale,
    x: anchor.x - (anchor.x - current.x) * ratio,
    y: anchor.y - (anchor.y - current.y) * ratio,
  };
}

/**
 * Maps a pointer position relative to a pane's top-left corner to the integer
 * native image pixel `(x, y)` under the pointer, or `null` if outside bounds.
 */
export function paneToImagePixel(panePoint: Point2D, view: View, image: Size): Point2D | null {
  if (image.width <= 0 || image.height <= 0 || view.scale <= 0) return null;
  const x = Math.floor((panePoint.x - view.x) / view.scale);
  const y = Math.floor((panePoint.y - view.y) / view.scale);
  if (x < 0 || y < 0 || x >= image.width || y >= image.height) return null;
  return { x, y };
}

/**
 * Computes the screen-space intersection of the zoomed image and its pane so
 * a CSS 1px repeating linear-gradient grid aligns exactly to native pixels.
 */
export function computeGridGeometry(pane: Size, view: View, image: Size): GridGeometry | null {
  if (pane.width <= 0 || pane.height <= 0 || image.width <= 0 || image.height <= 0 || view.scale <= 0) {
    return null;
  }
  const x0 = Math.max(0, view.x);
  const y0 = Math.max(0, view.y);
  const x1 = Math.min(pane.width, view.x + image.width * view.scale);
  const y1 = Math.min(pane.height, view.y + image.height * view.scale);
  if (x1 <= x0 || y1 <= y0) return null;
  return {
    left: x0,
    top: y0,
    width: x1 - x0,
    height: y1 - y0,
    cellSize: view.scale,
    offsetX: view.x - x0,
    offsetY: view.y - y0,
  };
}

function hexByte(value: number): string {
  return clamp(Math.round(value), 0, 255).toString(16).toUpperCase().padStart(2, "0");
}

/** Formats an RGBA pixel as `#RRGGBB`, or `#RRGGBBAA` when alpha < 255. */
export function rgbToHex(pixel: RgbaPixel): string {
  const base = `#${hexByte(pixel.r)}${hexByte(pixel.g)}${hexByte(pixel.b)}`;
  return clamp(Math.round(pixel.a), 0, 255) < 255 ? `${base}${hexByte(pixel.a)}` : base;
}

/** Computes per-channel signed difference (`actual - baseline`) and exactness. */
export function pixelDelta(baseline: RgbaPixel, actual: RgbaPixel): PixelDelta {
  const dr = actual.r - baseline.r;
  const dg = actual.g - baseline.g;
  const db = actual.b - baseline.b;
  const da = actual.a - baseline.a;
  const maxChannelDelta = Math.max(Math.abs(dr), Math.abs(dg), Math.abs(db), Math.abs(da));
  return {
    dr,
    dg,
    db,
    da,
    exact: maxChannelDelta === 0,
    maxChannelDelta,
  };
}

export function formatSignedDelta(value: number): string {
  if (value > 0) return `+${value}`;
  return String(value);
}

/** Concise human-readable delta string for tooltips and loupe readouts. */
export function formatDeltaSummary(delta: PixelDelta): string {
  if (delta.exact) return "Exact match";
  const parts = [
    `ΔR ${formatSignedDelta(delta.dr)}`,
    `ΔG ${formatSignedDelta(delta.dg)}`,
    `ΔB ${formatSignedDelta(delta.db)}`,
  ];
  if (delta.da !== 0) parts.push(`ΔA ${formatSignedDelta(delta.da)}`);
  return parts.join(" · ");
}

/** Computes the square native-pixel patch bounds centered on `(centerX, centerY)`. */
export function samplePatchBounds(
  centerX: number,
  centerY: number,
  gridSize = LOUPE_GRID_SIZE,
): { startX: number; startY: number; size: number; half: number } {
  const size = Math.max(1, gridSize % 2 === 0 ? gridSize + 1 : gridSize);
  const half = Math.floor(size / 2);
  return {
    startX: centerX - half,
    startY: centerY - half,
    size,
    half,
  };
}

/**
 * Computes floating loupe position near the cursor while keeping it inside
 * the viewport bounds.
 */
export function positionLoupe(cursor: Point2D, loupeSize: Size, viewport: Size, offset = 18, margin = 12): Point2D {
  let left = cursor.x + offset;
  let top = cursor.y + offset;
  if (left + loupeSize.width + margin > viewport.width) {
    left = cursor.x - loupeSize.width - offset;
  }
  if (top + loupeSize.height + margin > viewport.height) {
    top = cursor.y - loupeSize.height - offset;
  }
  return {
    x: clamp(left, margin, Math.max(margin, viewport.width - loupeSize.width - margin)),
    y: clamp(top, margin, Math.max(margin, viewport.height - loupeSize.height - margin)),
  };
}

/** Formats a scale factor as a percentage label (e.g. `1` -> `"100%"`). */
export function formatZoomPercent(scale: number): string {
  return `${Math.round(scale * 100)}%`;
}

/** True when `scale` is effectively equal to a target preset (e.g. 1.0 for 1:1). */
export function isNearScale(scale: number, target: number, epsilon = 0.005): boolean {
  return Math.abs(scale - target) <= epsilon;
}
