import { describe, expect, test } from "bun:test";
import {
  LOUPE_GRID_SIZE,
  MAX_SCALE,
  MIN_SCALE,
  PIXELATED_THRESHOLD,
  PIXEL_GRID_THRESHOLD,
  ZOOM_PRESETS,
  clampScale,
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

describe("visual pixel inspection zoom and thresholds", () => {
  test("clamps scale to [MIN_SCALE, MAX_SCALE] and handles non-finite inputs", () => {
    expect(clampScale(0.01)).toBe(MIN_SCALE);
    expect(clampScale(32)).toBe(MAX_SCALE);
    expect(clampScale(4)).toBe(4);
    expect(clampScale(Number.NaN)).toBe(1);
    expect(clampScale(Number.POSITIVE_INFINITY)).toBe(1);
    expect(ZOOM_PRESETS).toEqual([1, 2, 4, 8, 16]);
  });

  test("pixelation activates at >= 100% and 1px grid activates at >= 400%", () => {
    expect(shouldPixelate(0.5)).toBe(false);
    expect(shouldPixelate(0.99)).toBe(false);
    expect(shouldPixelate(PIXELATED_THRESHOLD)).toBe(true);
    expect(shouldPixelate(8)).toBe(true);

    expect(isPixelGridEligible(2)).toBe(false);
    expect(isPixelGridEligible(3.99)).toBe(false);
    expect(isPixelGridEligible(PIXEL_GRID_THRESHOLD)).toBe(true);
    expect(isPixelGridEligible(16)).toBe(true);

    expect(isPixelGridVisible(4, true, 1280, 720)).toBe(true);
    expect(isPixelGridVisible(4, false, 1280, 720)).toBe(false);
    expect(isPixelGridVisible(2, true, 1280, 720)).toBe(false);
    expect(isPixelGridVisible(8, true, 0, 720)).toBe(false);
  });

  test("computeFitScale fits width or both axes without upscaling above 100%", () => {
    expect(computeFitScale({ width: 640, height: 400 }, { width: 1280, height: 720 })).toBe(0.5);
    expect(computeFitScale({ width: 2000, height: 1000 }, { width: 800, height: 600 })).toBe(1);
    expect(computeFitScale({ width: 1200, height: 360 }, { width: 1200, height: 720 }, true)).toBe(0.5);
    expect(computeFitScale({ width: 0, height: 400 }, { width: 1280, height: 720 })).toBe(1);
  });

  test("zoomToScaleAt preserves the image coordinate under the anchor point", () => {
    const start = { scale: 2, x: -100, y: -50 };
    const anchor = { x: 200, y: 150 };
    const imgBefore = { x: (anchor.x - start.x) / start.scale, y: (anchor.y - start.y) / start.scale };

    const zoomed = zoomToScaleAt(start, 8, anchor);
    expect(zoomed.scale).toBe(8);
    const imgAfter = { x: (anchor.x - zoomed.x) / zoomed.scale, y: (anchor.y - zoomed.y) / zoomed.scale };
    expect(imgAfter.x).toBeCloseTo(imgBefore.x, 6);
    expect(imgAfter.y).toBeCloseTo(imgBefore.y, 6);
  });

  test("formatZoomPercent and isNearScale match zoom labels", () => {
    expect(formatZoomPercent(1)).toBe("100%");
    expect(formatZoomPercent(0.5)).toBe("50%");
    expect(formatZoomPercent(16)).toBe("1600%");
    expect(isNearScale(1.001, 1)).toBe(true);
    expect(isNearScale(1.05, 1)).toBe(false);
  });
});

describe("coordinate mapping and 1px grid geometry", () => {
  test("paneToImagePixel maps pane coordinates to exact native integer pixels", () => {
    const view = { scale: 4, x: 20, y: -40 };
    const image = { width: 100, height: 80 };

    // Top-left pixel (0, 0) spans x in [20, 24), y in [-40, -36)
    expect(paneToImagePixel({ x: 20, y: 0 }, view, image)).toEqual({ x: 0, y: 10 });
    expect(paneToImagePixel({ x: 23.9, y: 3.9 }, view, image)).toEqual({ x: 0, y: 10 });
    expect(paneToImagePixel({ x: 24, y: 4 }, view, image)).toEqual({ x: 1, y: 11 });

    // Outside image bounds returns null
    expect(paneToImagePixel({ x: 19, y: 10 }, view, image)).toBeNull();
    expect(paneToImagePixel({ x: 420, y: 10 }, view, image)).toBeNull();
    expect(paneToImagePixel({ x: 50, y: 280 }, view, image)).toBeNull();
  });

  test("computeGridGeometry clips to pane and computes exact sub-pixel grid offset", () => {
    const geom = computeGridGeometry(
      { width: 500, height: 300 },
      { scale: 8, x: -30, y: 12 },
      { width: 100, height: 100 },
    );
    expect(geom).toEqual({
      left: 0,
      top: 12,
      width: 500,
      height: 288,
      cellSize: 8,
      offsetX: -30,
      offsetY: 0,
    });

    // Completely panned off-screen returns null
    expect(
      computeGridGeometry({ width: 500, height: 300 }, { scale: 4, x: 600, y: 0 }, { width: 100, height: 100 }),
    ).toBeNull();
  });
});

describe("pixel color formatting, delta math, and loupe placement", () => {
  test("rgbToHex formats opaque pixels as #RRGGBB and translucent as #RRGGBBAA", () => {
    expect(rgbToHex({ r: 0, g: 0, b: 0, a: 255 })).toBe("#000000");
    expect(rgbToHex({ r: 255, g: 16, b: 171, a: 255 })).toBe("#FF10AB");
    expect(rgbToHex({ r: 10, g: 20, b: 30, a: 128 })).toBe("#0A141E80");
    expect(rgbToHex({ r: 300, g: -5, b: 15, a: 255 })).toBe("#FF000F");
  });

  test("pixelDelta computes signed channel differences and exactness", () => {
    const exact = pixelDelta({ r: 100, g: 120, b: 140, a: 255 }, { r: 100, g: 120, b: 140, a: 255 });
    expect(exact).toEqual({ dr: 0, dg: 0, db: 0, da: 0, exact: true, maxChannelDelta: 0 });
    expect(formatDeltaSummary(exact)).toBe("Exact match");

    const diff = pixelDelta({ r: 100, g: 120, b: 140, a: 255 }, { r: 112, g: 115, b: 140, a: 255 });
    expect(diff).toEqual({ dr: 12, dg: -5, db: 0, da: 0, exact: false, maxChannelDelta: 12 });
    expect(formatDeltaSummary(diff)).toBe("ΔR +12 · ΔG -5 · ΔB 0");

    const alphaDiff = pixelDelta({ r: 10, g: 10, b: 10, a: 255 }, { r: 10, g: 10, b: 10, a: 200 });
    expect(alphaDiff.exact).toBe(false);
    expect(alphaDiff.maxChannelDelta).toBe(55);
    expect(formatDeltaSummary(alphaDiff)).toBe("ΔR 0 · ΔG 0 · ΔB 0 · ΔA -55");
    expect(formatSignedDelta(0)).toBe("0");
    expect(formatSignedDelta(7)).toBe("+7");
    expect(formatSignedDelta(-3)).toBe("-3");
  });

  test("samplePatchBounds centers odd grids cleanly around cursor pixel", () => {
    expect(samplePatchBounds(50, 25)).toEqual({
      startX: 46,
      startY: 21,
      size: LOUPE_GRID_SIZE,
      half: 4,
    });
    expect(samplePatchBounds(0, 0, 8)).toEqual({
      startX: -4,
      startY: -4,
      size: 9,
      half: 4,
    });
  });

  test("positionLoupe flips near viewport edges so the loupe stays visible", () => {
    const size = { width: 260, height: 200 };
    const viewport = { width: 1000, height: 800 };

    expect(positionLoupe({ x: 100, y: 100 }, size, viewport)).toEqual({ x: 118, y: 118 });
    expect(positionLoupe({ x: 900, y: 700 }, size, viewport)).toEqual({ x: 622, y: 482 });
    expect(positionLoupe({ x: 0, y: 0 }, size, { width: 200, height: 150 })).toEqual({ x: 12, y: 12 });
  });
});
