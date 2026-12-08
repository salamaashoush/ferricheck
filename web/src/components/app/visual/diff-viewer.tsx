import {
  Check,
  ChevronDown,
  Crosshair,
  Grid3X3,
  ImageOff,
  Maximize2,
  Minimize2,
  Minus,
  Plus,
  Save,
  SquareDashed,
  X,
} from "lucide-react";
import { useTheme } from "next-themes";
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent, ReactNode } from "react";
import { createPortal } from "react-dom";
import { toast } from "sonner";
import { cn } from "cn";
import type { VisualComparison } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { SegmentedControl } from "#/components/app/toolbar";
import {
  LOUPE_GRID_SIZE,
  PIXEL_GRID_THRESHOLD,
  ZOOM_PRESETS,
  ZOOM_STEP,
  clamp,
  computeFitScale,
  computeGridGeometry,
  formatDeltaSummary,
  formatSignedDelta,
  formatZoomPercent,
  isNearScale,
  isPixelGridEligible,
  isPixelGridVisible,
  paneToImagePixel,
  pixelDelta,
  positionLoupe,
  rgbToHex,
  samplePatchBounds,
  shouldPixelate,
  zoomToScaleAt,
} from "#/components/app/visual/pixel-inspect";
import type { Point2D, RgbaPixel, Size, View } from "#/components/app/visual/pixel-inspect";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "#/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Skeleton } from "#/components/ui/skeleton";
import { Slider } from "#/components/ui/slider";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { DIFF_MODES } from "#/lib/search";
import type { DiffMode } from "#/lib/search";

export type { View } from "#/components/app/visual/pixel-inspect";

/** Rectangular pixel ignore region in native image pixel coordinates. */
export type IgnoreRegion = {
  x: number;
  y: number;
  width: number;
  height: number;
  reason?: string;
};

const MAX_IGNORE_REGIONS = 32;

function regionsEqual(a: IgnoreRegion[], b: IgnoreRegion[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const left = a[i];
    const right = b[i];
    if (!left || !right) return false;
    if (
      left.x !== right.x ||
      left.y !== right.y ||
      left.width !== right.width ||
      left.height !== right.height ||
      (left.reason ?? "") !== (right.reason ?? "")
    ) {
      return false;
    }
  }
  return true;
}

function clampPaneToImagePixel(panePoint: Point2D, view: View, image: Size): Point2D | null {
  if (image.width <= 0 || image.height <= 0 || view.scale <= 0) return null;
  const x = clamp(Math.floor((panePoint.x - view.x) / view.scale), 0, image.width - 1);
  const y = clamp(Math.floor((panePoint.y - view.y) / view.scale), 0, image.height - 1);
  return { x, y };
}

function rectFromPixels(start: Point2D, end: Point2D): IgnoreRegion {
  const x = Math.min(start.x, end.x);
  const y = Math.min(start.y, end.y);
  return {
    x,
    y,
    width: Math.abs(end.x - start.x) + 1,
    height: Math.abs(end.y - start.y) + 1,
  };
}

export const MODE_LABEL: Record<DiffMode, string> = {
  side: "Side by side",
  overlay: "Overlay",
  slider: "Slider",
  diff: "Diff",
};

const PAN = 40;
const LOUPE_CELL_PX = 12;
const LOUPE_CANVAS_PX = LOUPE_GRID_SIZE * LOUPE_CELL_PX;

/**
 * Zoom and pan shared by the panes of one viewer. `fit` is on until the
 * person zooms, and follows the pane's size while it is.
 */
export function useView(image: Size, options?: { containHeight?: boolean }) {
  const containHeight = options?.containHeight ?? false;
  const [pane, setPaneState] = useState<Size>({ width: 0, height: 0 });
  const [view, setView] = useState<View>({ scale: 1, x: 0, y: 0 });
  const [fit, setFit] = useState(true);
  const paneRef = useRef(pane);
  useLayoutEffect(() => {
    paneRef.current = pane;
  }, [pane]);

  const setPane = useCallback((next: Size) => {
    setPaneState((prev) => (prev.width === next.width && prev.height === next.height ? prev : next));
  }, []);

  useLayoutEffect(() => {
    if (fit) {
      const scale = computeFitScale(pane, image, containHeight);
      const x =
        containHeight && pane.width > image.width * scale ? Math.round((pane.width - image.width * scale) / 2) : 0;
      const y =
        containHeight && pane.height > image.height * scale ? Math.round((pane.height - image.height * scale) / 2) : 0;
      setView({ scale, x, y });
    }
  }, [fit, pane, image, containHeight]);

  const zoomAt = useCallback((factor: number, at?: Point2D) => {
    setFit(false);
    setView((current) => {
      const anchor = at ?? { x: paneRef.current.width / 2, y: paneRef.current.height / 2 };
      const rawTarget = current.scale * factor;
      const target = rawTarget >= PIXEL_GRID_THRESHOLD ? Math.round(rawTarget) : rawTarget;
      return zoomToScaleAt(current, target, anchor);
    });
  }, []);

  const setScale = useCallback((targetScale: number, at?: Point2D) => {
    setFit(false);
    setView((current) => {
      const anchor = at ?? { x: paneRef.current.width / 2, y: paneRef.current.height / 2 };
      return zoomToScaleAt(current, targetScale, anchor);
    });
  }, []);

  const panBy = useCallback((dx: number, dy: number) => {
    setFit(false);
    setView((current) => ({ ...current, x: current.x + dx, y: current.y + dy }));
  }, []);

  const zoomIn = useCallback(() => zoomAt(ZOOM_STEP), [zoomAt]);
  const zoomOut = useCallback(() => zoomAt(1 / ZOOM_STEP), [zoomAt]);
  const toNative = useCallback(() => setScale(1), [setScale]);
  const toFit = useCallback(() => setFit(true), []);

  const fitted = computeFitScale(pane, image, containHeight);
  const height = !containHeight && image.height ? Math.round(image.height * fitted) : undefined;

  return useMemo(
    () => ({
      view,
      pane,
      fit,
      /** The canvas fits the screenshot at its fitted size, within its bounds. */
      height,
      setPane,
      zoomIn,
      zoomOut,
      zoomAt,
      setScale,
      toNative,
      panBy,
      toFit,
    }),
    [view, pane, fit, height, setPane, zoomIn, zoomOut, zoomAt, setScale, toNative, panBy, toFit],
  );
}

type ViewControls = ReturnType<typeof useView>;

/** The image's own size: as the comparison recorded it, or read once it loads. */
export function useNaturalSize(width: number | null | undefined, height: number | null | undefined, src?: string) {
  const [size, setSize] = useState<Size>({ width: width ?? 0, height: height ?? 0 });
  useEffect(() => {
    if (width && height) {
      setSize({ width, height });
      return;
    }
    if (!src) {
      setSize({ width: 0, height: 0 });
      return;
    }
    let cancelled = false;
    const ac = new AbortController();
    const image = new Image();
    image.addEventListener(
      "load",
      () => {
        if (!cancelled) setSize({ width: image.naturalWidth, height: image.naturalHeight });
      },
      { signal: ac.signal },
    );
    image.src = src;
    return () => {
      cancelled = true;
      ac.abort();
    };
  }, [width, height, src]);
  return size;
}

type ImageSampler = {
  ready: boolean;
  tainted: boolean;
  failed: boolean;
  width: number;
  height: number;
  samplePixel: (x: number, y: number) => RgbaPixel | null;
  drawPatch: (ctx: CanvasRenderingContext2D, centerX: number, centerY: number, dark?: boolean) => boolean;
};

const EMPTY_SAMPLER_STATE = {
  ready: false,
  tainted: false,
  failed: false,
  width: 0,
  height: 0,
  data: null as ImageData | null,
};

/**
 * Loads an image into an offscreen canvas so the pixel loupe can read native
 * RGBA pixels and render 9×9 crisp magnified patches. Distinguishes CORS
 * taint (`tainted: true`) from load failures (`failed: true`).
 */
function useImageSampler(src: string | undefined, active: boolean): ImageSampler {
  const [state, setState] = useState(EMPTY_SAMPLER_STATE);

  useEffect(() => {
    setState(EMPTY_SAMPLER_STATE);
    if (!src || !active) return;

    let cancelled = false;
    const ac = new AbortController();

    const load = (withCors: boolean) => {
      const img = new Image();
      if (withCors) img.crossOrigin = "anonymous";
      img.addEventListener(
        "load",
        () => {
          if (cancelled) return;
          const width = img.naturalWidth;
          const height = img.naturalHeight;
          if (!width || !height) {
            setState({ ready: false, tainted: false, failed: true, width: 0, height: 0, data: null });
            return;
          }
          const canvas = document.createElement("canvas");
          try {
            canvas.width = width;
            canvas.height = height;
            const ctx = canvas.getContext("2d", { willReadFrequently: true });
            if (!ctx) {
              setState({ ready: true, tainted: true, failed: false, width, height, data: null });
              return;
            }
            ctx.drawImage(img, 0, 0);
            const data = ctx.getImageData(0, 0, width, height);
            setState({ ready: true, tainted: false, failed: false, width, height, data });
          } catch {
            setState({ ready: true, tainted: true, failed: false, width, height, data: null });
          } finally {
            // Release temporary canvas backing store immediately after reading pixel bytes.
            canvas.width = 0;
            canvas.height = 0;
          }
        },
        { signal: ac.signal },
      );
      img.addEventListener(
        "error",
        () => {
          if (cancelled) return;
          if (withCors) {
            load(false);
          } else {
            setState({ ready: false, tainted: false, failed: true, width: 0, height: 0, data: null });
          }
        },
        { signal: ac.signal },
      );
      img.src = src;
    };

    load(true);
    return () => {
      cancelled = true;
      ac.abort();
    };
  }, [src, active]);

  const samplePixel = useCallback(
    (x: number, y: number): RgbaPixel | null => {
      const { data, width, height } = state;
      if (!data || x < 0 || y < 0 || x >= width || y >= height) return null;
      const offset = (y * width + x) * 4;
      return {
        r: data.data[offset] ?? 0,
        g: data.data[offset + 1] ?? 0,
        b: data.data[offset + 2] ?? 0,
        a: data.data[offset + 3] ?? 255,
      };
    },
    [state],
  );

  const drawPatch = useCallback(
    (ctx: CanvasRenderingContext2D, centerX: number, centerY: number, dark = true): boolean => {
      const { data, width, height } = state;
      if (!data) return false;
      const { startX, startY, size, half } = samplePatchBounds(centerX, centerY, LOUPE_GRID_SIZE);
      const checkerA = dark ? "#2a2a2e" : "#e4e4e7";
      const checkerB = dark ? "#1f1f23" : "#f4f4f5";
      ctx.imageSmoothingEnabled = false;
      ctx.clearRect(0, 0, size * LOUPE_CELL_PX, size * LOUPE_CELL_PX);

      for (let row = 0; row < size; row++) {
        for (let col = 0; col < size; col++) {
          const px = startX + col;
          const py = startY + row;
          const dx = col * LOUPE_CELL_PX;
          const dy = row * LOUPE_CELL_PX;
          // Theme-aware checkerboard base for transparency and out-of-bounds pixels.
          ctx.fillStyle = (row + col) % 2 === 0 ? checkerA : checkerB;
          ctx.fillRect(dx, dy, LOUPE_CELL_PX, LOUPE_CELL_PX);
          if (px >= 0 && py >= 0 && px < width && py < height) {
            const offset = (py * width + px) * 4;
            const r = data.data[offset] ?? 0;
            const g = data.data[offset + 1] ?? 0;
            const b = data.data[offset + 2] ?? 0;
            const a = (data.data[offset + 3] ?? 255) / 255;
            ctx.fillStyle = `rgba(${r}, ${g}, ${b}, ${a})`;
            ctx.fillRect(dx, dy, LOUPE_CELL_PX, LOUPE_CELL_PX);
          }
        }
      }

      // Subtle 1px pixel grid inside the magnifier.
      ctx.strokeStyle = dark ? "rgba(255, 255, 255, 0.16)" : "rgba(0, 0, 0, 0.14)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      for (let i = 1; i < size; i++) {
        const pos = i * LOUPE_CELL_PX + 0.5;
        ctx.moveTo(pos, 0);
        ctx.lineTo(pos, size * LOUPE_CELL_PX);
        ctx.moveTo(0, pos);
        ctx.lineTo(size * LOUPE_CELL_PX, pos);
      }
      ctx.stroke();

      // High-contrast center pixel crosshair frame.
      const cx = half * LOUPE_CELL_PX;
      const cy = half * LOUPE_CELL_PX;
      ctx.strokeStyle = "rgba(0, 0, 0, 0.85)";
      ctx.lineWidth = 2;
      ctx.strokeRect(cx + 0.5, cy + 0.5, LOUPE_CELL_PX - 1, LOUPE_CELL_PX - 1);
      ctx.strokeStyle = "rgba(255, 255, 255, 0.95)";
      ctx.lineWidth = 1;
      ctx.strokeRect(cx + 1.5, cy + 1.5, LOUPE_CELL_PX - 3, LOUPE_CELL_PX - 3);
      return true;
    },
    [state],
  );

  return useMemo(
    () => ({
      ready: state.ready,
      tainted: state.tainted,
      failed: state.failed,
      width: state.width,
      height: state.height,
      samplePixel,
      drawPatch,
    }),
    [state.ready, state.tainted, state.failed, state.width, state.height, samplePixel, drawPatch],
  );
}

function Picture({ src, alt, view, className }: { src: string; alt: string; view: View; className?: string }) {
  const [state, setState] = useState<"loading" | "ready" | "failed">("loading");
  useEffect(() => setState("loading"), [src]);
  if (state === "failed") {
    return (
      <div className="flex h-full items-center justify-center">
        <EmptyState
          variant="inline"
          title="Image not available."
          description="It may have been deleted with the run's artifacts."
        />
      </div>
    );
  }
  const pixelated = shouldPixelate(view.scale);
  return (
    <>
      {state === "loading" && <Skeleton className="absolute inset-3" />}
      <img
        src={src}
        alt={alt}
        draggable={false}
        onLoad={() => setState("ready")}
        onError={() => setState("failed")}
        className={cn("absolute top-0 left-0 max-w-none origin-top-left select-none", className)}
        style={{
          transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})`,
          imageRendering: pixelated ? "pixelated" : undefined,
        }}
      />
    </>
  );
}

/** Screen-space 1px native pixel grid aligned to image pixels at >= 400% zoom via crisp SVG pattern. */
function PixelGridOverlay({ pane, view, image, visible }: { pane: Size; view: View; image: Size; visible: boolean }) {
  const patternId = useId();
  if (!visible) return null;
  const geom = computeGridGeometry(pane, view, image);
  if (!geom) return null;
  const cell = geom.cellSize;
  return (
    <svg
      aria-hidden
      data-pixel-grid
      className="pointer-events-none absolute z-[2]"
      width={geom.width}
      height={geom.height}
      style={{ left: geom.left, top: geom.top }}
    >
      <defs>
        <pattern
          id={patternId}
          width={cell}
          height={cell}
          x={geom.offsetX}
          y={geom.offsetY}
          patternUnits="userSpaceOnUse"
        >
          <path
            d={`M ${cell} 0.5 L 0.5 0.5 L 0.5 ${cell}`}
            fill="none"
            stroke="rgba(128, 128, 128, 0.36)"
            strokeWidth="1"
            shapeRendering="crispEdges"
          />
        </pattern>
      </defs>
      <rect width="100%" height="100%" fill={`url(#${patternId})`} />
    </svg>
  );
}

type HoverState = {
  pixel: Point2D;
  client: Point2D;
};

/** Live dual-canvas 9×9 pixel loupe floating near the pointer via a body portal above dialogs. */
function PixelLoupe({
  hover,
  expectedSampler,
  actualSampler,
  hasExpected,
  hasActual,
}: {
  hover: HoverState;
  expectedSampler: ImageSampler;
  actualSampler: ImageSampler;
  hasExpected: boolean;
  hasActual: boolean;
}) {
  const { resolvedTheme } = useTheme();
  const isDark = resolvedTheme
    ? resolvedTheme === "dark"
    : typeof document !== "undefined" && document.documentElement.classList.contains("dark");
  const expectedCanvasRef = useRef<HTMLCanvasElement>(null);
  const actualCanvasRef = useRef<HTMLCanvasElement>(null);

  const expectedError = expectedSampler.tainted
    ? "Cross-origin unavailable"
    : expectedSampler.failed
      ? "Image failed to load"
      : null;
  const actualError = actualSampler.tainted
    ? "Cross-origin unavailable"
    : actualSampler.failed
      ? "Image failed to load"
      : null;

  const expectedPixel =
    hasExpected && !expectedError ? expectedSampler.samplePixel(hover.pixel.x, hover.pixel.y) : null;
  const actualPixel = hasActual && !actualError ? actualSampler.samplePixel(hover.pixel.x, hover.pixel.y) : null;
  const delta = expectedPixel && actualPixel ? pixelDelta(expectedPixel, actualPixel) : null;

  const expectedDraw = expectedSampler.drawPatch;
  const actualDraw = actualSampler.drawPatch;

  useEffect(() => {
    if (hasExpected && expectedCanvasRef.current && !expectedError) {
      const ctx = expectedCanvasRef.current.getContext("2d");
      if (ctx) expectedDraw(ctx, hover.pixel.x, hover.pixel.y, isDark);
    }
    if (hasActual && actualCanvasRef.current && !actualError) {
      const ctx = actualCanvasRef.current.getContext("2d");
      if (ctx) actualDraw(ctx, hover.pixel.x, hover.pixel.y, isDark);
    }
  }, [
    hover.pixel.x,
    hover.pixel.y,
    hasExpected,
    hasActual,
    expectedError,
    actualError,
    expectedDraw,
    actualDraw,
    isDark,
  ]);

  const dual = hasExpected && hasActual;
  const estWidth = dual ? 268 : 156;
  const estHeight = dual ? 244 : 204;
  const viewport =
    typeof window !== "undefined"
      ? { width: window.innerWidth, height: window.innerHeight }
      : { width: 1280, height: 800 };
  const pos = positionLoupe(hover.client, { width: estWidth, height: estHeight }, viewport);

  if (typeof document === "undefined") return null;

  return createPortal(
    <div
      role="status"
      aria-live="off"
      data-pixel-loupe
      className="pointer-events-none fixed z-[60] rounded-lg border border-border-strong bg-popover/95 p-2.5 text-popover-foreground shadow-lg backdrop-blur-sm"
      style={{ left: pos.x, top: pos.y }}
    >
      <div className="mb-2 flex items-center justify-between gap-3">
        <span className="font-mono type-meta font-medium text-foreground tabular-nums">
          ({hover.pixel.x}, {hover.pixel.y})
        </span>
        {delta && (
          <span
            className={cn(
              "rounded-full border px-1.5 py-0.5 font-mono text-[11px] leading-none font-medium tabular-nums",
              delta.exact
                ? "border-ok/30 bg-ok-subtle text-ok-foreground"
                : "border-bad/30 bg-bad-subtle text-bad-foreground",
            )}
          >
            {delta.exact ? "Exact" : `Δmax ${delta.maxChannelDelta}`}
          </span>
        )}
      </div>

      <div className={cn("grid gap-2.5", dual ? "grid-cols-2" : "grid-cols-1")}>
        {hasExpected && (
          <div className="flex flex-col gap-1.5">
            <span className="type-label text-faint">Baseline</span>
            {expectedError ? (
              <div
                className="flex items-center justify-center rounded-sm border border-border-strong bg-sunken p-2 text-center text-[11px] leading-tight text-muted-foreground"
                style={{ width: LOUPE_CANVAS_PX, height: LOUPE_CANVAS_PX }}
              >
                {expectedError}
              </div>
            ) : (
              <canvas
                ref={expectedCanvasRef}
                width={LOUPE_CANVAS_PX}
                height={LOUPE_CANVAS_PX}
                className="rounded-sm border border-border-strong bg-sunken"
                style={{ width: LOUPE_CANVAS_PX, height: LOUPE_CANVAS_PX, imageRendering: "pixelated" }}
              />
            )}
            {expectedPixel ? (
              <span className="inline-flex items-center gap-1.5 font-mono text-[11px] text-foreground tabular-nums">
                <span
                  aria-hidden
                  className="size-2.5 shrink-0 rounded-[2px] border border-border-strong"
                  style={{
                    backgroundColor: `rgba(${expectedPixel.r}, ${expectedPixel.g}, ${expectedPixel.b}, ${expectedPixel.a / 255})`,
                  }}
                />
                {rgbToHex(expectedPixel)}
              </span>
            ) : (
              <span className="font-mono text-[11px] text-faint">—</span>
            )}
          </div>
        )}
        {hasActual && (
          <div className="flex flex-col gap-1.5">
            <span className="type-label text-faint">Actual</span>
            {actualError ? (
              <div
                className="flex items-center justify-center rounded-sm border border-border-strong bg-sunken p-2 text-center text-[11px] leading-tight text-muted-foreground"
                style={{ width: LOUPE_CANVAS_PX, height: LOUPE_CANVAS_PX }}
              >
                {actualError}
              </div>
            ) : (
              <canvas
                ref={actualCanvasRef}
                width={LOUPE_CANVAS_PX}
                height={LOUPE_CANVAS_PX}
                className="rounded-sm border border-border-strong bg-sunken"
                style={{ width: LOUPE_CANVAS_PX, height: LOUPE_CANVAS_PX, imageRendering: "pixelated" }}
              />
            )}
            {actualPixel ? (
              <span className="inline-flex items-center gap-1.5 font-mono text-[11px] text-foreground tabular-nums">
                <span
                  aria-hidden
                  className="size-2.5 shrink-0 rounded-[2px] border border-border-strong"
                  style={{
                    backgroundColor: `rgba(${actualPixel.r}, ${actualPixel.g}, ${actualPixel.b}, ${actualPixel.a / 255})`,
                  }}
                />
                {rgbToHex(actualPixel)}
              </span>
            ) : (
              <span className="font-mono text-[11px] text-faint">—</span>
            )}
          </div>
        )}
      </div>

      {delta && (
        <div className="mt-2 border-t pt-1.5 font-mono text-[11px] tabular-nums">
          {delta.exact ? (
            <span className="text-ok-foreground">Exact match</span>
          ) : (
            <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 text-muted-foreground">
              <span className={delta.dr !== 0 ? "text-foreground" : undefined}>ΔR {formatSignedDelta(delta.dr)}</span>
              <span className={delta.dg !== 0 ? "text-foreground" : undefined}>ΔG {formatSignedDelta(delta.dg)}</span>
              <span className={delta.db !== 0 ? "text-foreground" : undefined}>ΔB {formatSignedDelta(delta.db)}</span>
              {delta.da !== 0 && <span className="text-foreground">ΔA {formatSignedDelta(delta.da)}</span>}
            </div>
          )}
        </div>
      )}
    </div>,
    document.body,
  );
}

/** Renders saved/draft pixel ignore regions aligned to native image coordinates. */
function IgnoreRegionsOverlay({
  regions,
  draft,
  view,
  canEdit,
  maskMode,
  onRemove,
}: {
  regions: IgnoreRegion[];
  draft: IgnoreRegion | null;
  view: View;
  canEdit: boolean;
  maskMode: boolean;
  onRemove: (index: number) => void;
}) {
  if (regions.length === 0 && !draft) return null;
  return (
    <div className="pointer-events-none absolute inset-0 z-[5]" data-ignore-regions>
      {regions.map((region, index) => {
        const left = view.x + region.x * view.scale;
        const top = view.y + region.y * view.scale;
        const width = Math.max(4, region.width * view.scale);
        const height = Math.max(4, region.height * view.scale);
        return (
          <div
            key={`${region.x}-${region.y}-${region.width}-${region.height}-${index}`}
            data-ignore-region
            className="group pointer-events-auto absolute border-2 border-amber-500/90 bg-amber-500/20 shadow-[inset_0_0_0_1px_rgba(255,255,255,0.25)] transition-colors hover:border-amber-400 hover:bg-amber-500/30"
            style={{ left, top, width, height }}
            title={`Ignore region (${region.x}, ${region.y}) ${region.width}×${region.height}px`}
          >
            {canEdit && (
              <button
                type="button"
                data-mask-delete
                aria-label={`Remove ignore region ${index + 1}`}
                onPointerDown={(event) => event.stopPropagation()}
                onClick={(event) => {
                  event.stopPropagation();
                  onRemove(index);
                }}
                className={cn(
                  "absolute top-1 right-1 flex size-6 items-center justify-center rounded-full border border-amber-600 bg-background text-foreground shadow-sm transition-opacity hover:bg-destructive hover:text-white focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none [@media(hover:none)]:opacity-100",
                  maskMode ? "opacity-100" : "opacity-0 group-hover:opacity-100",
                )}
              >
                <X className="size-3.5" aria-hidden="true" />
              </button>
            )}
          </div>
        );
      })}
      {draft && (
        <div
          data-ignore-region-draft
          className="pointer-events-none absolute border-2 border-dashed border-violet-500 bg-violet-500/20"
          style={{
            left: view.x + draft.x * view.scale,
            top: view.y + draft.y * view.scale,
            width: Math.max(2, draft.width * view.scale),
            height: Math.max(2, draft.height * view.scale),
          }}
        />
      )}
    </div>
  );
}

/**
 * One pane of the canvas: drag pans (or draws an ignore mask when mask mode is
 * active), Ctrl or Cmd with the wheel zooms about the pointer, and with focus
 * the arrow keys pan.
 */
function Pane({
  label,
  comparisonKey,
  controls,
  image,
  gridVisible,
  loupeEnabled,
  maskMode,
  masks,
  draftMask,
  canEditMasks,
  onDraftMask,
  onAddMask,
  onRemoveMask,
  fullscreen,
  onHover,
  children,
  measure,
  className,
}: {
  label: string;
  comparisonKey: string;
  controls: ViewControls;
  image: Size;
  gridVisible: boolean;
  loupeEnabled: boolean;
  maskMode: boolean;
  masks: IgnoreRegion[];
  draftMask: IgnoreRegion | null;
  canEditMasks: boolean;
  onDraftMask: (rect: IgnoreRegion | null) => void;
  onAddMask: (rect: IgnoreRegion) => void;
  onRemoveMask: (index: number) => void;
  fullscreen?: boolean;
  onHover: (hover: HoverState | null) => void;
  children: ReactNode;
  measure?: boolean;
  className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number } | null>(null);
  const maskDragStart = useRef<Point2D | null>(null);
  const [paneSize, setPaneSize] = useState<Size>({ width: 0, height: 0 });
  const { setPane, zoomAt, panBy, view } = controls;

  useEffect(() => {
    if (!maskMode || !canEditMasks) {
      maskDragStart.current = null;
      onDraftMask(null);
    }
  }, [maskMode, canEditMasks, onDraftMask]);

  useEffect(() => {
    maskDragStart.current = null;
    drag.current = null;
    onDraftMask(null);
  }, [comparisonKey, onDraftMask]);

  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const sync = () => {
      const next = { width: element.clientWidth, height: element.clientHeight };
      setPaneSize((prev) => (prev.width === next.width && prev.height === next.height ? prev : next));
      if (measure) setPane(next);
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(element);
    return () => observer.disconnect();
  }, [measure, setPane]);

  useEffect(() => {
    const element = ref.current;
    if (!element) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      const box = element.getBoundingClientRect();
      zoomAt(event.deltaY < 0 ? ZOOM_STEP : 1 / ZOOM_STEP, {
        x: event.clientX - box.left,
        y: event.clientY - box.top,
      });
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [zoomAt]);

  const updateHover = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (drag.current || maskDragStart.current) {
      onHover(null);
      return;
    }
    const element = ref.current;
    if (!element) return;
    const box = element.getBoundingClientRect();
    const pixel = paneToImagePixel({ x: event.clientX - box.left, y: event.clientY - box.top }, view, image);
    if (!pixel) {
      onHover(null);
      return;
    }
    onHover({ pixel, client: { x: event.clientX, y: event.clientY } });
  };

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || (event.target as HTMLElement).closest("[data-divider], [data-mask-delete]")) return;
    if (maskMode && canEditMasks) {
      const element = ref.current;
      if (!element) return;
      const box = element.getBoundingClientRect();
      const start = paneToImagePixel({ x: event.clientX - box.left, y: event.clientY - box.top }, view, image);
      if (!start) return;
      maskDragStart.current = start;
      onDraftMask(rectFromPixels(start, start));
      onHover(null);
      event.currentTarget.setPointerCapture(event.pointerId);
      return;
    }
    drag.current = { x: event.clientX, y: event.clientY };
    onHover(null);
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (maskDragStart.current) {
      if (!maskMode || !canEditMasks) {
        maskDragStart.current = null;
        onDraftMask(null);
        return;
      }
      const element = ref.current;
      if (!element) return;
      const box = element.getBoundingClientRect();
      const current = clampPaneToImagePixel({ x: event.clientX - box.left, y: event.clientY - box.top }, view, image);
      if (current) {
        onDraftMask(rectFromPixels(maskDragStart.current, current));
      }
      return;
    }
    if (drag.current) {
      panBy(event.clientX - drag.current.x, event.clientY - drag.current.y);
      drag.current = { x: event.clientX, y: event.clientY };
      return;
    }
    updateHover(event);
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (maskDragStart.current) {
      const start = maskDragStart.current;
      maskDragStart.current = null;
      if (maskMode && canEditMasks) {
        const element = ref.current;
        if (element) {
          const box = element.getBoundingClientRect();
          const end = clampPaneToImagePixel({ x: event.clientX - box.left, y: event.clientY - box.top }, view, image);
          if (end) {
            const rect = rectFromPixels(start, end);
            if (rect.width >= 2 && rect.height >= 2) {
              onAddMask(rect);
            }
          }
        }
      }
      onDraftMask(null);
    }
    drag.current = null;
  };

  const onPointerCancel = () => {
    maskDragStart.current = null;
    onDraftMask(null);
    drag.current = null;
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const moves: Record<string, [number, number]> = {
      ArrowLeft: [PAN, 0],
      ArrowRight: [-PAN, 0],
      ArrowUp: [0, PAN],
      ArrowDown: [0, -PAN],
    };
    const move = moves[event.key];
    if (!move || event.target !== event.currentTarget) return;
    event.preventDefault();
    event.stopPropagation();
    panBy(move[0], move[1]);
  };

  return (
    <div className={cn("flex min-w-0 flex-1 flex-col", fullscreen && "min-h-0", className)}>
      <span className="shrink-0 px-4 py-1.5 type-label text-faint">{label}</span>
      <div
        ref={ref}
        role="application"
        tabIndex={0}
        aria-label={
          maskMode ? `${label}. Drag to draw an ignore mask region.` : `${label}. Drag or use the arrow keys to pan.`
        }
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
        onPointerLeave={() => onHover(null)}
        onKeyDown={onKeyDown}
        className={cn(
          "relative touch-none overflow-hidden bg-sunken focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset",
          maskMode || loupeEnabled ? "cursor-crosshair" : "cursor-grab active:cursor-grabbing",
          fullscreen ? "min-h-0 flex-1" : "h-[360px] max-h-[360px] min-h-[200px] lg:h-[480px] lg:max-h-[480px]",
        )}
        style={!fullscreen && controls.height ? { height: controls.height } : undefined}
      >
        {children}
        <PixelGridOverlay pane={paneSize} view={view} image={image} visible={gridVisible} />
        <IgnoreRegionsOverlay
          regions={masks}
          draft={draftMask}
          view={view}
          canEdit={canEditMasks}
          maskMode={maskMode}
          onRemove={onRemoveMask}
        />
      </div>
    </div>
  );
}

/** Slider view: the actual clipped at a divider the keyboard and pointer move. */
function Divider({
  position,
  onChange,
  onDragStart,
}: {
  position: number;
  onChange: (position: number) => void;
  onDragStart?: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const move = (clientX: number) => {
    const box = ref.current?.parentElement?.getBoundingClientRect();
    if (box) onChange(clamp(((clientX - box.left) / box.width) * 100, 0, 100));
  };
  return (
    <div
      ref={ref}
      data-divider
      role="slider"
      tabIndex={0}
      aria-label="Divider between baseline and actual"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(position)}
      aria-valuetext={`${Math.round(position)}% baseline`}
      onPointerDown={(event) => {
        event.stopPropagation();
        onDragStart?.();
        event.currentTarget.setPointerCapture(event.pointerId);
        move(event.clientX);
      }}
      onPointerMove={(event) => {
        event.stopPropagation();
        if (event.buttons === 1) move(event.clientX);
      }}
      onKeyDown={(event) => {
        const step = event.shiftKey ? 10 : 1;
        const next: Record<string, number> = {
          ArrowLeft: position - step,
          ArrowRight: position + step,
          Home: 0,
          End: 100,
        };
        if (next[event.key] === undefined) return;
        event.preventDefault();
        event.stopPropagation();
        onChange(clamp(next[event.key] ?? position, 0, 100));
      }}
      className="absolute inset-y-0 z-10 flex w-6 -translate-x-1/2 cursor-ew-resize justify-center focus-visible:outline-none [&:focus-visible>span]:ring-2 [&:focus-visible>span]:ring-ring"
      style={{ left: `${position}%` }}
    >
      <span aria-hidden className="h-full w-0.5 bg-foreground" />
    </div>
  );
}

function ZoomControls({
  controls,
  gridEnabled,
  loupeEnabled,
  maskMode,
  canEditMasks,
  masksDisabled,
  maskCount,
  masksDirty,
  fullscreen,
  onToggleGrid,
  onToggleLoupe,
  onToggleMask,
  onToggleFullscreen,
}: {
  controls: ViewControls;
  gridEnabled: boolean;
  loupeEnabled: boolean;
  maskMode: boolean;
  canEditMasks: boolean;
  masksDisabled: boolean;
  maskCount: number;
  masksDirty: boolean;
  fullscreen: boolean;
  onToggleGrid: () => void;
  onToggleLoupe: () => void;
  onToggleMask: () => void;
  onToggleFullscreen: () => void;
}) {
  const percentLabel = formatZoomPercent(controls.view.scale);
  const isNative = !controls.fit && isNearScale(controls.view.scale, 1);
  const gridEligible = isPixelGridEligible(controls.view.scale);
  const gridActive = gridEnabled && gridEligible;

  return (
    <div className="flex flex-wrap items-center gap-2">
      <div
        className="inline-flex h-8 items-center divide-x divide-border rounded-md border border-border bg-background"
        role="group"
        aria-label="Zoom"
      >
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              className="h-full w-7 rounded-none rounded-l-[5px] text-muted-foreground hover:text-foreground focus-visible:z-10"
              aria-label="Zoom out"
              onClick={controls.zoomOut}
            >
              <Minus className="size-3.5" aria-hidden="true" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>Zoom out (-)</TooltipContent>
        </Tooltip>

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="sm"
              className="h-full gap-1 rounded-none px-2 font-mono type-meta text-foreground tabular-nums focus-visible:z-10"
              aria-label={`Zoom level ${percentLabel}. Choose zoom preset.`}
            >
              {controls.fit ? (
                <span className="inline-flex items-baseline gap-1">
                  <span className="font-sans text-muted-foreground">Fit</span>
                  <span>{percentLabel}</span>
                </span>
              ) : (
                <span>{percentLabel}</span>
              )}
              <ChevronDown className="size-3 text-faint" aria-hidden="true" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-44">
            <DropdownMenuItem onSelect={controls.toFit} className="justify-between">
              <span className="flex items-center gap-2">
                <Check className={cn("size-3.5", controls.fit ? "opacity-100" : "opacity-0")} aria-hidden="true" />
                {fullscreen ? "Fit to view" : "Fit to width"}
              </span>
              <span className="font-mono text-xs text-faint">0</span>
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            {ZOOM_PRESETS.map((preset) => {
              const selected = !controls.fit && isNearScale(controls.view.scale, preset);
              return (
                <DropdownMenuItem
                  key={preset}
                  onSelect={() => controls.setScale(preset)}
                  className="justify-between tabular-nums"
                >
                  <span className="flex items-center gap-2">
                    <Check className={cn("size-3.5", selected ? "opacity-100" : "opacity-0")} aria-hidden="true" />
                    {preset === 1 ? "100% (1:1)" : `${preset * 100}%`}
                  </span>
                  {preset === 1 && <span className="font-mono text-xs text-faint">1</span>}
                </DropdownMenuItem>
              );
            })}
          </DropdownMenuContent>
        </DropdownMenu>

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              className="h-full w-7 rounded-none text-muted-foreground hover:text-foreground focus-visible:z-10"
              aria-label="Zoom in"
              onClick={controls.zoomIn}
            >
              <Plus className="size-3.5" aria-hidden="true" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>Zoom in (+)</TooltipContent>
        </Tooltip>

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="sm"
              className={cn(
                "h-full rounded-none rounded-r-[5px] px-2 font-mono type-meta tabular-nums focus-visible:z-10",
                isNative ? "bg-accent font-medium text-foreground" : "text-muted-foreground hover:text-foreground",
              )}
              aria-label="1:1 native pixels"
              aria-pressed={isNative}
              onClick={controls.toNative}
            >
              1:1
            </Button>
          </TooltipTrigger>
          <TooltipContent>1:1 native pixels (1)</TooltipContent>
        </Tooltip>
      </div>

      <div
        className="inline-flex h-8 items-center gap-0.5 rounded-md border border-border bg-sunken/80 p-0.5"
        role="group"
        aria-label="Pixel inspection tools"
      >
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              className={cn(
                "size-7 rounded-[4px] p-0",
                gridActive
                  ? "bg-background text-foreground shadow-xs ring-1 ring-border/80 hover:bg-background"
                  : "text-muted-foreground hover:bg-background/60 hover:text-foreground",
              )}
              aria-label="Toggle 1px pixel grid"
              aria-pressed={gridActive}
              onClick={onToggleGrid}
            >
              <Grid3X3 className="size-3.5" aria-hidden="true" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>
            {gridEligible
              ? `1px pixel grid ${gridEnabled ? "on" : "off"} (G)`
              : `1px pixel grid — zooms to ${PIXEL_GRID_THRESHOLD * 100}% (G)`}
          </TooltipContent>
        </Tooltip>

        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              className={cn(
                "size-7 rounded-[4px] p-0",
                loupeEnabled
                  ? "bg-background text-foreground shadow-xs ring-1 ring-border/80 hover:bg-background"
                  : "text-muted-foreground hover:bg-background/60 hover:text-foreground",
              )}
              aria-label="Toggle pixel loupe"
              aria-pressed={loupeEnabled}
              onClick={onToggleLoupe}
            >
              <Crosshair className="size-3.5" aria-hidden="true" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>Pixel loupe {loupeEnabled ? "on" : "off"} (L)</TooltipContent>
        </Tooltip>

        {canEditMasks && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="sm"
                className={cn(
                  "h-7 gap-1.5 rounded-[4px] px-2 type-meta",
                  maskMode
                    ? "bg-warn-subtle text-warn-foreground ring-1 ring-warn/35 hover:bg-warn-subtle hover:text-warn-foreground"
                    : masksDirty
                      ? "text-warn-foreground hover:bg-warn-subtle/60 hover:text-warn-foreground"
                      : "text-muted-foreground hover:bg-background/60 hover:text-foreground",
                )}
                aria-label="Toggle ignore mask mode"
                aria-pressed={maskMode}
                disabled={masksDisabled}
                onClick={onToggleMask}
              >
                <SquareDashed className="size-3.5" aria-hidden="true" />
                <span>Mask</span>
                {maskCount > 0 && (
                  <span
                    className={cn(
                      "inline-flex min-w-4 items-center justify-center rounded px-1 font-mono text-[11px] leading-4 tabular-nums",
                      maskMode || masksDirty
                        ? "bg-warn/20 text-warn-foreground"
                        : "bg-foreground/10 text-muted-foreground",
                    )}
                  >
                    {maskCount}
                  </span>
                )}
                {masksDirty && <span aria-hidden="true" className="size-1.5 rounded-full bg-warn" />}
              </Button>
            </TooltipTrigger>
            <TooltipContent>
              {masksDisabled ? "Masks unavailable until loaded" : `Draw ignore masks ${maskMode ? "on" : "off"} (M)`}
            </TooltipContent>
          </Tooltip>
        )}
      </div>

      <div aria-hidden="true" className="hidden h-4 w-px bg-border sm:block" />

      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            variant="ghost"
            size="icon-sm"
            className="size-8 text-muted-foreground hover:text-foreground"
            aria-label={fullscreen ? "Exit fullscreen lightbox" : "Open fullscreen lightbox"}
            aria-pressed={fullscreen}
            onClick={onToggleFullscreen}
          >
            {fullscreen ? (
              <Minimize2 className="size-3.5" aria-hidden="true" />
            ) : (
              <Maximize2 className="size-3.5" aria-hidden="true" />
            )}
          </Button>
        </TooltipTrigger>
        <TooltipContent>{fullscreen ? "Exit fullscreen (Esc)" : "Fullscreen lightbox (F)"}</TooltipContent>
      </Tooltip>
    </div>
  );
}

/** Whether a keyboard event belongs to a text field, menu, or an unrelated modal. */
function isTypingOrOtherDialog(event: KeyboardEvent): boolean {
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return true;
  const target = event.target instanceof HTMLElement ? event.target : null;
  if (target) {
    const editableHost = target.closest("[contenteditable]");
    const isEditable =
      target.isContentEditable || (editableHost !== null && editableHost.getAttribute("contenteditable") !== "false");
    if (
      isEditable ||
      target.closest('input, textarea, select, [role="textbox"], [role="combobox"], [role="menu"], [role="listbox"]')
    ) {
      return true;
    }
    const dialog = target.closest('[role="dialog"], [role="alertdialog"]');
    if (dialog && !dialog.hasAttribute("data-visual-lightbox")) return true;
  }
  if (
    typeof document !== "undefined" &&
    document.querySelector('[role="dialog"]:not([data-visual-lightbox]), [role="alertdialog"], [role="menu"]')
  ) {
    return true;
  }
  return false;
}

/**
 * One screenshot against its baseline: side by side, overlaid with an
 * opacity, behind a divider, or as the diff ferridriver marked. Every view
 * shares one zoom and pan, with 1:1 native pixels, 1px pixel grid, live
 * dual-canvas pixel loupe, and fullscreen lightbox inspection.
 */
export function DiffViewer({
  comparison,
  imageUrl,
  mode,
  onMode,
  controls,
  defaultBranch,
  imageSize,
  masks,
  canEditMasks = false,
  masksDisabled = false,
  savingMasks = false,
  onSaveMasks,
}: {
  comparison: VisualComparison;
  imageUrl: (kind: "actual" | "expected" | "diff") => string;
  mode: DiffMode;
  onMode: (mode: DiffMode) => void;
  controls: ViewControls;
  defaultBranch: string;
  /** Pre-resolved natural image dimensions to avoid duplicate Image loads. */
  imageSize?: Size;
  /** Saved pixel ignore regions for this snapshot and browser. */
  masks?: IgnoreRegion[];
  /** Whether the user can draw/delete/save ignore regions. */
  canEditMasks?: boolean;
  /** Temporarily disables mask editing & saving while masks are loading or failed to load. */
  masksDisabled?: boolean;
  savingMasks?: boolean;
  onSaveMasks?: (regions: IgnoreRegion[]) => void | Promise<void>;
}) {
  const [opacity, setOpacity] = useState(50);
  const [divider, setDivider] = useState(50);
  const [gridEnabled, setGridEnabled] = useState(true);
  const [loupeEnabled, setLoupeEnabled] = useState(false);
  const [maskMode, setMaskMode] = useState(false);
  const [localEdit, setLocalEdit] = useState<{ comparisonId: string; regions: IgnoreRegion[] } | null>(null);
  const [activeDraftRect, setActiveDraftRect] = useState<IgnoreRegion | null>(null);
  const [fullscreen, setFullscreen] = useState(false);
  const [hover, setHover] = useState<HoverState | null>(null);

  const effectiveCanEditMasks = canEditMasks && !masksDisabled;
  const activeMaskMode = effectiveCanEditMasks && maskMode;

  const savedMasks = useMemo(() => masks ?? [], [masks]);
  const hasLocalEdit = localEdit !== null && localEdit.comparisonId === comparison.id;
  const draftMasks = hasLocalEdit ? localEdit.regions : savedMasks;
  const masksDirty = hasLocalEdit && !regionsEqual(localEdit.regions, savedMasks);

  useEffect(() => {
    setLocalEdit(null);
    setActiveDraftRect(null);
  }, [comparison.id]);

  useEffect(() => {
    if (!activeMaskMode) setActiveDraftRect(null);
  }, [activeMaskMode]);

  const addMask = useCallback(
    (rect: IgnoreRegion) => {
      if (!effectiveCanEditMasks) return;
      if (draftMasks.length >= MAX_IGNORE_REGIONS) {
        toast.error(`You can add up to ${MAX_IGNORE_REGIONS} ignore masks per screenshot.`);
        return;
      }
      setLocalEdit({ comparisonId: comparison.id, regions: [...draftMasks, rect] });
    },
    [effectiveCanEditMasks, draftMasks, comparison.id],
  );

  const removeMask = useCallback(
    (index: number) => {
      if (!effectiveCanEditMasks) return;
      const next = draftMasks.filter((_, idx) => idx !== index);
      setLocalEdit(regionsEqual(next, savedMasks) ? null : { comparisonId: comparison.id, regions: next });
    },
    [effectiveCanEditMasks, draftMasks, savedMasks, comparison.id],
  );

  const discardMasks = useCallback(() => {
    setLocalEdit(null);
    setActiveDraftRect(null);
  }, []);

  const handleSaveMasks = useCallback(() => {
    if (!onSaveMasks || savingMasks || masksDisabled || !masksDirty) return;
    const submittedComparisonId = comparison.id;
    const submittedRegions = draftMasks;
    void Promise.resolve(onSaveMasks(submittedRegions))
      .then(() => {
        setLocalEdit((prev) =>
          prev && prev.comparisonId === submittedComparisonId && prev.regions === submittedRegions ? null : prev,
        );
      })
      .catch(() => {
        // Error toast is already surfaced by useAction; keep local edits so the user can retry.
      });
  }, [onSaveMasks, savingMasks, masksDisabled, masksDirty, comparison.id, draftMasks]);

  const { images } = comparison;
  const actual = images.actual ? imageUrl("actual") : undefined;
  const expected = images.expected ? imageUrl("expected") : undefined;
  const diff = images.diff ? imageUrl("diff") : undefined;
  const compared = Boolean(actual && expected);
  const shown: DiffMode = compared ? (mode === "diff" && !diff ? "side" : mode) : "side";

  const fallbackNatural = useNaturalSize(
    imageSize ? imageSize.width : comparison.width,
    imageSize ? imageSize.height : comparison.height,
    imageSize ? undefined : (actual ?? expected),
  );
  const natural = imageSize ?? fallbackNatural;
  const naturalMemo = useMemo(
    () => ({ width: natural.width, height: natural.height }),
    [natural.width, natural.height],
  );
  const fullscreenControls = useView(naturalMemo, { containHeight: true });
  const activeControls = fullscreen ? fullscreenControls : controls;

  // Load offscreen pixel samplers only when the loupe is enabled (or hovered while active).
  const expectedSampler = useImageSampler(expected, loupeEnabled);
  const actualSampler = useImageSampler(actual, loupeEnabled);

  const modes = useMemo(
    () =>
      DIFF_MODES.filter((item) => item !== "diff" || diff).map((item) => ({
        value: item,
        label: MODE_LABEL[item],
      })),
    [diff],
  );

  // Clear hover state whenever the active screenshot or fullscreen state changes.
  useEffect(() => {
    setHover(null);
  }, [comparison.id, fullscreen, shown]);

  const toggleGrid = useCallback(() => {
    if (!isPixelGridEligible(activeControls.view.scale)) {
      activeControls.setScale(PIXEL_GRID_THRESHOLD);
      setGridEnabled(true);
      return;
    }
    setGridEnabled((prev) => !prev);
  }, [activeControls]);

  const toggleLoupe = useCallback(() => {
    const next = !loupeEnabled;
    setLoupeEnabled(next);
    if (next) {
      setMaskMode(false);
      setActiveDraftRect(null);
    } else {
      setHover(null);
    }
  }, [loupeEnabled]);

  const toggleMask = useCallback(() => {
    if (!effectiveCanEditMasks) return;
    const next = !maskMode;
    setMaskMode(next);
    if (next) {
      setLoupeEnabled(false);
      setHover(null);
    } else {
      setActiveDraftRect(null);
    }
  }, [effectiveCanEditMasks, maskMode]);

  const cycleMode = useCallback(
    (step: 1 | -1) => {
      if (!compared || modes.length < 2) return;
      const idx = modes.findIndex((item) => item.value === shown);
      const next = modes[(idx + step + modes.length) % modes.length];
      if (next) onMode(next.value);
    },
    [compared, modes, shown, onMode],
  );

  const shortcutsRef = useRef({ activeControls, toggleGrid, toggleLoupe, toggleMask, cycleMode });
  useEffect(() => {
    shortcutsRef.current = { activeControls, toggleGrid, toggleLoupe, toggleMask, cycleMode };
  });

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || isTypingOrOtherDialog(event)) return;
      const {
        activeControls: currentControls,
        toggleGrid: onGrid,
        toggleLoupe: onLoupe,
        toggleMask: onMask,
        cycleMode: onCycle,
      } = shortcutsRef.current;
      const key = event.key;
      if (key === "+" || key === "=") {
        event.preventDefault();
        currentControls.zoomIn();
      } else if (key === "-") {
        event.preventDefault();
        currentControls.zoomOut();
      } else if (key === "0") {
        event.preventDefault();
        currentControls.toFit();
      } else if (key === "1") {
        event.preventDefault();
        currentControls.toNative();
      } else if (key === "g" || key === "G") {
        event.preventDefault();
        onGrid();
      } else if (key === "l" || key === "L") {
        event.preventDefault();
        onLoupe();
      } else if (key === "m" || key === "M") {
        event.preventDefault();
        onMask();
      } else if (key === "f" || key === "F") {
        event.preventDefault();
        setFullscreen((prev) => !prev);
      } else if (key === "[") {
        event.preventDefault();
        onCycle(-1);
      } else if (key === "]") {
        event.preventDefault();
        onCycle(1);
      }
    };
    // Capture phase runs before global `Shortcuts` bubble listener so `g` does not arm the `g` navigation leader.
    window.addEventListener("keydown", onKeyDown, { capture: true });
    return () => window.removeEventListener("keydown", onKeyDown, { capture: true });
  }, []);

  if (!actual && !expected) {
    return (
      <EmptyState
        icon={ImageOff}
        title="No screenshot to compare"
        description={
          comparison.message ??
          "The page never held still long enough for two screenshots in a row to match, so there is nothing to approve."
        }
      />
    );
  }

  const comparisonKey = `${comparison.id}:${actual ?? ""}:${expected ?? ""}:${diff ?? ""}`;

  const renderSurface = (activeViewControls: ViewControls, isFullscreen: boolean) => {
    const view = activeViewControls.view;
    const gridVisible = isPixelGridVisible(view.scale, gridEnabled, natural.width, natural.height);
    const hoveredBaseline =
      hover && expected && !expectedSampler.tainted && !expectedSampler.failed
        ? expectedSampler.samplePixel(hover.pixel.x, hover.pixel.y)
        : null;
    const hoveredActual =
      hover && actual && !actualSampler.tainted && !actualSampler.failed
        ? actualSampler.samplePixel(hover.pixel.x, hover.pixel.y)
        : null;
    const hoveredDelta = hoveredBaseline && hoveredActual ? pixelDelta(hoveredBaseline, hoveredActual) : null;

    return (
      <div className={cn("flex flex-col", isFullscreen && "min-h-0 flex-1")}>
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-background px-4 py-2">
          {compared ? (
            <SegmentedControl label="View" size="sm" items={modes} value={shown} onChange={onMode} />
          ) : (
            <span className="text-muted-foreground">
              {comparison.status === "new"
                ? `No baseline yet. Approving makes this the baseline for ${comparison.branch}.`
                : `Compared with the baseline on ${comparison.baselineBranch ?? defaultBranch}.`}
            </span>
          )}
          <ZoomControls
            controls={activeViewControls}
            gridEnabled={gridEnabled}
            loupeEnabled={loupeEnabled}
            maskMode={activeMaskMode}
            canEditMasks={canEditMasks}
            masksDisabled={masksDisabled}
            maskCount={draftMasks.length}
            masksDirty={masksDirty}
            fullscreen={isFullscreen}
            onToggleGrid={toggleGrid}
            onToggleLoupe={toggleLoupe}
            onToggleMask={toggleMask}
            onToggleFullscreen={() => setFullscreen((prev) => !prev)}
          />
        </div>

        {compared && shown === "overlay" && (
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-3 border-b bg-sunken/40 px-4 py-1.5">
            <span className="type-meta text-muted-foreground">Overlay blend</span>
            <div className="flex items-center gap-2.5">
              <span aria-hidden="true" className="type-meta text-faint">
                Baseline
              </span>
              <div className="w-40">
                <Slider
                  aria-label="Opacity of the actual screenshot"
                  min={0}
                  max={100}
                  step={5}
                  value={[opacity]}
                  onValueChange={([next]) => setOpacity(next ?? 50)}
                />
              </div>
              <span aria-hidden="true" className="type-meta text-faint">
                Actual
              </span>
              <span className="w-9 text-right font-mono type-meta text-muted-foreground tabular-nums">{opacity}%</span>
            </div>
          </div>
        )}

        {canEditMasks && (activeMaskMode || masksDirty) && (
          <div
            className={cn(
              "flex shrink-0 flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b px-4 py-1.5",
              masksDirty ? "border-warn/25 bg-warn-subtle/60" : "bg-sunken/50",
            )}
          >
            <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
              <span
                aria-hidden="true"
                className={cn("size-2 shrink-0 rounded-full", masksDirty ? "bg-warn" : "bg-warn/70")}
              />
              {masksDirty ? (
                <>
                  <span data-masks-unsaved className="type-meta font-medium text-warn-foreground tabular-nums">
                    {draftMasks.length === 0
                      ? "Unsaved changes — all masks removed"
                      : `${draftMasks.length} unsaved ignore ${draftMasks.length === 1 ? "mask" : "masks"}`}
                  </span>
                  <span aria-hidden="true" className="hidden text-faint sm:inline">
                    ·
                  </span>
                  <span className="hidden type-meta text-muted-foreground sm:inline">
                    Drag to add, click × on a region to remove
                  </span>
                </>
              ) : (
                <>
                  <span className="type-meta font-medium text-foreground">Ignore mask mode</span>
                  <span aria-hidden="true" className="hidden text-faint sm:inline">
                    ·
                  </span>
                  <span className="type-meta text-muted-foreground">
                    {draftMasks.length > 0
                      ? `${draftMasks.length} saved — drag on any screenshot to add another`
                      : "Drag on any screenshot to mask dynamic regions"}
                  </span>
                </>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {masksDirty ? (
                <>
                  <Button
                    size="xs"
                    variant="ghost"
                    className="h-7 px-2.5 type-meta text-muted-foreground hover:text-foreground"
                    disabled={savingMasks}
                    onClick={discardMasks}
                  >
                    Discard
                  </Button>
                  <Button
                    size="xs"
                    variant="default"
                    className="h-7 gap-1.5 px-2.5 type-meta tabular-nums"
                    disabled={savingMasks || masksDisabled}
                    onClick={handleSaveMasks}
                  >
                    <Save className="size-3.5" aria-hidden="true" />
                    {savingMasks
                      ? "Saving…"
                      : draftMasks.length === 0
                        ? "Clear masks"
                        : `Save masks (${draftMasks.length})`}
                  </Button>
                </>
              ) : (
                <Button size="xs" variant="outline" className="h-7 px-2.5 type-meta" onClick={toggleMask}>
                  Done
                </Button>
              )}
            </div>
          </div>
        )}

        <div
          className={cn(
            "flex flex-col divide-y sm:flex-row sm:divide-x sm:divide-y-0",
            isFullscreen && "min-h-0 flex-1",
          )}
        >
          {shown === "side" && expected && (
            <Pane
              label="Baseline"
              comparisonKey={comparisonKey}
              controls={activeViewControls}
              image={naturalMemo}
              gridVisible={gridVisible}
              loupeEnabled={loupeEnabled}
              maskMode={activeMaskMode}
              masks={draftMasks}
              draftMask={activeDraftRect}
              canEditMasks={effectiveCanEditMasks}
              onDraftMask={setActiveDraftRect}
              onAddMask={addMask}
              onRemoveMask={removeMask}
              fullscreen={isFullscreen}
              onHover={setHover}
              measure
            >
              <Picture src={expected} alt={`Baseline of ${comparison.name}`} view={view} />
            </Pane>
          )}
          {shown === "side" && actual && (
            <Pane
              label="Actual"
              comparisonKey={comparisonKey}
              controls={activeViewControls}
              image={naturalMemo}
              gridVisible={gridVisible}
              loupeEnabled={loupeEnabled}
              maskMode={activeMaskMode}
              masks={draftMasks}
              draftMask={activeDraftRect}
              canEditMasks={effectiveCanEditMasks}
              onDraftMask={setActiveDraftRect}
              onAddMask={addMask}
              onRemoveMask={removeMask}
              fullscreen={isFullscreen}
              onHover={setHover}
              measure={!expected}
            >
              <Picture src={actual} alt={`Actual ${comparison.name}`} view={view} />
            </Pane>
          )}
          {shown === "overlay" && expected && actual && (
            <Pane
              label="Actual over baseline"
              comparisonKey={comparisonKey}
              controls={activeViewControls}
              image={naturalMemo}
              gridVisible={gridVisible}
              loupeEnabled={loupeEnabled}
              maskMode={activeMaskMode}
              masks={draftMasks}
              draftMask={activeDraftRect}
              canEditMasks={effectiveCanEditMasks}
              onDraftMask={setActiveDraftRect}
              onAddMask={addMask}
              onRemoveMask={removeMask}
              fullscreen={isFullscreen}
              onHover={setHover}
              measure
            >
              <Picture src={expected} alt={`Baseline of ${comparison.name}`} view={view} />
              <div className="pointer-events-none absolute inset-0" style={{ opacity: opacity / 100 }}>
                <Picture src={actual} alt={`Actual ${comparison.name}`} view={view} />
              </div>
            </Pane>
          )}
          {shown === "slider" && expected && actual && (
            <Pane
              label="Baseline, then actual past the divider"
              comparisonKey={comparisonKey}
              controls={activeViewControls}
              image={naturalMemo}
              gridVisible={gridVisible}
              loupeEnabled={loupeEnabled}
              maskMode={activeMaskMode}
              masks={draftMasks}
              draftMask={activeDraftRect}
              canEditMasks={effectiveCanEditMasks}
              onDraftMask={setActiveDraftRect}
              onAddMask={addMask}
              onRemoveMask={removeMask}
              fullscreen={isFullscreen}
              onHover={setHover}
              measure
            >
              <Picture src={expected} alt={`Baseline of ${comparison.name}`} view={view} />
              <div className="pointer-events-none absolute inset-0" style={{ clipPath: `inset(0 0 0 ${divider}%)` }}>
                <Picture src={actual} alt={`Actual ${comparison.name}`} view={view} />
              </div>
              <Divider position={divider} onChange={setDivider} onDragStart={() => setHover(null)} />
            </Pane>
          )}
          {shown === "diff" && diff && (
            <Pane
              label="Differences in red"
              comparisonKey={comparisonKey}
              controls={activeViewControls}
              image={naturalMemo}
              gridVisible={gridVisible}
              loupeEnabled={loupeEnabled}
              maskMode={activeMaskMode}
              masks={draftMasks}
              draftMask={activeDraftRect}
              canEditMasks={effectiveCanEditMasks}
              onDraftMask={setActiveDraftRect}
              onAddMask={addMask}
              onRemoveMask={removeMask}
              fullscreen={isFullscreen}
              onHover={setHover}
              measure
            >
              <Picture src={diff} alt={`Differences in ${comparison.name}`} view={view} />
            </Pane>
          )}
        </div>

        {(natural.width > 0 || hover) && (
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-x-4 gap-y-1 border-t bg-sunken/60 px-4 py-1.5 font-mono type-meta text-muted-foreground tabular-nums">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              {natural.width > 0 && natural.height > 0 && (
                <span>
                  {natural.width} × {natural.height} px
                </span>
              )}
              {shouldPixelate(view.scale) && <span className="text-faint">1:1 crisp pixels</span>}
              {gridVisible && <span className="text-faint">1px grid</span>}
            </div>
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              {hover ? (
                <>
                  <span className="text-foreground">
                    x:{hover.pixel.x} y:{hover.pixel.y}
                  </span>
                  {hoveredBaseline && <span>Base {rgbToHex(hoveredBaseline)}</span>}
                  {hoveredActual && <span>Actual {rgbToHex(hoveredActual)}</span>}
                  {hoveredDelta && (
                    <span className={hoveredDelta.exact ? "text-ok-foreground" : "text-bad-foreground"}>
                      {formatDeltaSummary(hoveredDelta)}
                    </span>
                  )}
                </>
              ) : (
                <span className="font-sans text-faint">
                  {activeMaskMode
                    ? "Press M to exit mask mode · F fullscreen"
                    : loupeEnabled
                      ? "Hover image to inspect pixels"
                      : effectiveCanEditMasks
                        ? "Press M to mask · L for loupe · G for grid · F fullscreen"
                        : "Press L for pixel loupe · G for grid · F fullscreen"}
                </span>
              )}
            </div>
          </div>
        )}
      </div>
    );
  };

  return (
    <>
      {renderSurface(controls, false)}

      <Dialog open={fullscreen} onOpenChange={setFullscreen}>
        <DialogContent
          data-visual-lightbox
          showCloseButton={false}
          className="flex h-[94vh] w-[96vw] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-none"
        >
          <div className="flex shrink-0 items-center justify-between gap-3 border-b bg-background px-4 py-2.5">
            <div className="min-w-0">
              <DialogTitle className="truncate type-heading">{comparison.name}</DialogTitle>
              <DialogDescription className="sr-only">
                Fullscreen visual diff inspector with zoom, 1px pixel grid, and live pixel loupe.
              </DialogDescription>
            </div>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label="Close fullscreen lightbox"
              onClick={() => setFullscreen(false)}
            >
              <X aria-hidden="true" />
            </Button>
          </div>
          {fullscreen && renderSurface(fullscreenControls, true)}
        </DialogContent>
      </Dialog>

      {loupeEnabled && hover && (
        <PixelLoupe
          hover={hover}
          expectedSampler={expectedSampler}
          actualSampler={actualSampler}
          hasExpected={Boolean(expected)}
          hasActual={Boolean(actual)}
        />
      )}
    </>
  );
}
