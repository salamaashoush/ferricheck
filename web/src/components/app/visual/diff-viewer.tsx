import { ImageOff, Minus, Plus } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent, ReactNode } from "react";
import { cn } from "cn";
import type { VisualComparison } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { Slider } from "#/components/ui/slider";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

export const MODES = ["side", "overlay", "slider", "diff"] as const;
export type Mode = (typeof MODES)[number];

export const MODE_LABEL: Record<Mode, string> = {
  side: "Side by side",
  overlay: "Overlay",
  slider: "Slider",
  diff: "Diff",
};

const MIN_SCALE = 0.05;
const MAX_SCALE = 8;
const STEP = 1.25;
const PAN = 40;

/** Where every pane's image sits: one transform, so panes move together. */
export type View = { scale: number; x: number; y: number };

type Size = { width: number; height: number };

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}

/** The scale that fits the image's width into a pane, never above 100%. */
function fitScale(pane: Size, image: Size): number {
  if (!pane.width || !image.width) return 1;
  return clamp(pane.width / image.width, MIN_SCALE, 1);
}

/**
 * Zoom and pan shared by the panes of one viewer. `fit` is on until the
 * person zooms, and follows the pane's size while it is.
 */
export function useView(image: Size) {
  const [pane, setPane] = useState<Size>({ width: 0, height: 0 });
  const [view, setView] = useState<View>({ scale: 1, x: 0, y: 0 });
  const [fit, setFit] = useState(true);
  useLayoutEffect(() => {
    if (fit) setView({ scale: fitScale(pane, image), x: 0, y: 0 });
  }, [fit, pane, image]);
  const zoomAt = useCallback((factor: number, at?: { x: number; y: number }) => {
    setFit(false);
    setView((current) => {
      const scale = clamp(current.scale * factor, MIN_SCALE, MAX_SCALE);
      const point = at ?? { x: 0, y: 0 };
      const ratio = scale / current.scale;
      return { scale, x: point.x - (point.x - current.x) * ratio, y: point.y - (point.y - current.y) * ratio };
    });
  }, []);
  const panBy = useCallback((dx: number, dy: number) => {
    setView((current) => ({ ...current, x: current.x + dx, y: current.y + dy }));
  }, []);
  const fitted = fitScale(pane, image);
  return {
    view,
    fit,
    /** The canvas fits the screenshot at its fitted size, within its bounds. */
    height: image.height ? Math.round(image.height * fitted) : undefined,
    setPane,
    zoomIn: () => zoomAt(STEP),
    zoomOut: () => zoomAt(1 / STEP),
    zoomAt,
    panBy,
    toFit: () => setFit(true),
  };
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
    if (!src) return;
    const image = new Image();
    image.onload = () => setSize({ width: image.naturalWidth, height: image.naturalHeight });
    image.src = src;
  }, [width, height, src]);
  return size;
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
        style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})` }}
      />
    </>
  );
}

/**
 * One pane of the canvas: drag pans, Ctrl or Cmd with the wheel zooms about
 * the pointer, and with focus the arrow keys pan.
 */
function Pane({
  label,
  controls,
  children,
  measure,
  className,
}: {
  label: string;
  controls: ViewControls;
  children: ReactNode;
  measure?: boolean;
  className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number } | null>(null);
  const { setPane, zoomAt, panBy } = controls;
  useLayoutEffect(() => {
    if (!measure || !ref.current) return;
    const element = ref.current;
    const observer = new ResizeObserver(() => setPane({ width: element.clientWidth, height: element.clientHeight }));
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
      zoomAt(event.deltaY < 0 ? STEP : 1 / STEP, { x: event.clientX - box.left, y: event.clientY - box.top });
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [zoomAt]);
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || (event.target as HTMLElement).closest("[data-divider]")) return;
    drag.current = { x: event.clientX, y: event.clientY };
    event.currentTarget.setPointerCapture(event.pointerId);
  };
  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!drag.current) return;
    panBy(event.clientX - drag.current.x, event.clientY - drag.current.y);
    drag.current = { x: event.clientX, y: event.clientY };
  };
  const onPointerUp = () => {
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
    <div className={cn("flex min-w-0 flex-1 flex-col", className)}>
      <span className="px-3 py-1.5 type-label text-faint">{label}</span>
      <div
        ref={ref}
        role="group"
        tabIndex={0}
        aria-label={`${label}. Drag or use the arrow keys to pan.`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onKeyDown={onKeyDown}
        className="relative h-[360px] max-h-[360px] min-h-[200px] cursor-grab touch-none overflow-hidden bg-sunken focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset active:cursor-grabbing lg:h-[480px] lg:max-h-[480px]"
        style={controls.height ? { height: controls.height } : undefined}
      >
        {children}
      </div>
    </div>
  );
}

/** Slider view: the actual clipped at a divider the keyboard and pointer move. */
function Divider({ position, onChange }: { position: number; onChange: (position: number) => void }) {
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
        event.currentTarget.setPointerCapture(event.pointerId);
        move(event.clientX);
      }}
      onPointerMove={(event) => event.buttons === 1 && move(event.clientX)}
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

function ZoomControls({ controls }: { controls: ViewControls }) {
  const percent = Math.round(controls.view.scale * 100);
  return (
    <div className="flex items-center gap-1" role="group" aria-label="Zoom">
      <Tooltip>
        <TooltipTrigger asChild>
          <Button variant="outline" size="icon-sm" aria-label="Zoom out" onClick={controls.zoomOut}>
            <Minus />
          </Button>
        </TooltipTrigger>
        <TooltipContent>Zoom out (-)</TooltipContent>
      </Tooltip>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            variant="outline"
            size="sm"
            className="w-16 tabular-nums"
            aria-label={`Zoom ${percent}%, fit to width`}
            aria-pressed={controls.fit}
            onClick={controls.toFit}
          >
            {percent}%
          </Button>
        </TooltipTrigger>
        <TooltipContent>Fit to width (0)</TooltipContent>
      </Tooltip>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button variant="outline" size="icon-sm" aria-label="Zoom in" onClick={controls.zoomIn}>
            <Plus />
          </Button>
        </TooltipTrigger>
        <TooltipContent>Zoom in (+)</TooltipContent>
      </Tooltip>
    </div>
  );
}

/**
 * One screenshot against its baseline: side by side, overlaid with an
 * opacity, behind a divider, or as the diff ferridriver marked. Every view
 * shares one zoom and pan.
 */
export function DiffViewer({
  comparison,
  imageUrl,
  mode,
  onMode,
  controls,
  defaultBranch,
}: {
  comparison: VisualComparison;
  imageUrl: (kind: "actual" | "expected" | "diff") => string;
  mode: Mode;
  onMode: (mode: Mode) => void;
  controls: ViewControls;
  defaultBranch: string;
}) {
  const [opacity, setOpacity] = useState(50);
  const [divider, setDivider] = useState(50);
  const { images } = comparison;
  const actual = images.actual ? imageUrl("actual") : undefined;
  const expected = images.expected ? imageUrl("expected") : undefined;
  const diff = images.diff ? imageUrl("diff") : undefined;
  const compared = Boolean(actual && expected);
  const shown: Mode = compared ? (mode === "diff" && !diff ? "side" : mode) : "side";
  const view = controls.view;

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

  const modes = MODES.filter((item) => item !== "diff" || diff).map((item) => ({
    value: item,
    label: MODE_LABEL[item],
  }));

  return (
    <div className="flex flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2">
        {compared ? (
          <SegmentedControl label="View" size="sm" items={modes} value={shown} onChange={onMode} />
        ) : (
          <span className="text-muted-foreground">
            {comparison.status === "new"
              ? `No baseline yet. Approving makes this the baseline for ${comparison.branch}.`
              : `Compared with the baseline on ${comparison.baselineBranch ?? defaultBranch}.`}
          </span>
        )}
        {compared && shown === "overlay" && (
          <div className="flex w-48 items-center gap-2">
            <span aria-hidden className="shrink-0 text-muted-foreground">
              Actual
            </span>
            <Slider
              aria-label="Opacity of the actual screenshot"
              min={0}
              max={100}
              step={5}
              value={[opacity]}
              onValueChange={([next]) => setOpacity(next ?? 50)}
            />
            <span className="w-9 shrink-0 text-right type-meta text-faint tabular-nums">{opacity}%</span>
          </div>
        )}
        <div className="ml-auto">
          <ZoomControls controls={controls} />
        </div>
      </div>
      <div className="flex divide-x">
        {shown === "side" && expected && (
          <Pane label="Baseline" controls={controls} measure>
            <Picture src={expected} alt={`Baseline of ${comparison.name}`} view={view} />
          </Pane>
        )}
        {shown === "side" && actual && (
          <Pane label="Actual" controls={controls} measure={!expected}>
            <Picture src={actual} alt={`Actual ${comparison.name}`} view={view} />
          </Pane>
        )}
        {shown === "overlay" && expected && actual && (
          <Pane label="Actual over baseline" controls={controls} measure>
            <Picture src={expected} alt={`Baseline of ${comparison.name}`} view={view} />
            <div className="absolute inset-0" style={{ opacity: opacity / 100 }}>
              <Picture src={actual} alt={`Actual ${comparison.name}`} view={view} />
            </div>
          </Pane>
        )}
        {shown === "slider" && expected && actual && (
          <Pane label="Baseline, then actual past the divider" controls={controls} measure>
            <Picture src={expected} alt={`Baseline of ${comparison.name}`} view={view} />
            <div className="absolute inset-0" style={{ clipPath: `inset(0 0 0 ${divider}%)` }}>
              <Picture src={actual} alt={`Actual ${comparison.name}`} view={view} />
            </div>
            <Divider position={divider} onChange={setDivider} />
          </Pane>
        )}
        {shown === "diff" && diff && (
          <Pane label="Differences in red" controls={controls} measure>
            <Picture src={diff} alt={`Differences in ${comparison.name}`} view={view} />
          </Pane>
        )}
      </div>
    </div>
  );
}
