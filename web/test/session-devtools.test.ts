import { describe, expect, test } from "bun:test";
import { readFrame, readFrameViewport, roundCoord, sniffImageMime } from "#/components/app/recorder/input";
import {
  DEVICE_PRESETS,
  GEOLOCATION_PRESETS,
  LOCALE_PRESETS,
  MAX_DEVTOOLS_ENTRIES,
  TIMEZONE_PRESETS,
  applyConsoleBatch,
  applyConsoleEntry,
  applyNetworkBatch,
  applyNetworkEntry,
  buildCurlCommand,
  findDevicePreset,
  geolocationLabel,
  isNetworkError,
  isNetworkPending,
  normalizeNavigationUrl,
  shellSingleQuote,
} from "#/components/app/session/presets";
import type { ConsoleEntry, NetworkEntry } from "#/components/app/session/presets";

function net(id: string, overrides: Partial<NetworkEntry> = {}): NetworkEntry {
  return {
    id,
    method: "GET",
    url: `https://example.com/api/${id}`,
    status: 200,
    startMs: 100,
    durationMs: 42,
    ...overrides,
  };
}

function log(text: string, overrides: Partial<ConsoleEntry> = {}): ConsoleEntry {
  return {
    atMs: 250,
    level: "log",
    text,
    ...overrides,
  };
}

describe("applyNetworkEntry", () => {
  test("upserts by id in place, preserving slot order across pending → completed", () => {
    const r1 = net("req-1", { status: 0, durationMs: 0 });
    const r2 = net("req-2", { status: 200, durationMs: 15 });
    const r3 = net("req-3", { status: 0, durationMs: 0 });

    let list: NetworkEntry[] = [];
    list = applyNetworkEntry(list, r1);
    list = applyNetworkEntry(list, r2);
    list = applyNetworkEntry(list, r3);

    const r1Done = net("req-1", { status: 200, durationMs: 120, sizeBytes: 4096 });
    const updated = applyNetworkEntry(list, r1Done);

    expect(updated).toHaveLength(3);
    expect(updated.map((e) => e.id)).toEqual(["req-1", "req-2", "req-3"]);
    expect(updated[0]?.status).toBe(200);
    expect(updated[0]?.durationMs).toBe(120);
    expect(updated[0]?.sizeBytes).toBe(4096);
    // Original list is not mutated.
    expect(list[0]?.status).toBe(0);
  });

  test("caps at 200 entries by default, evicting the oldest", () => {
    let list: NetworkEntry[] = [];
    for (let i = 0; i < MAX_DEVTOOLS_ENTRIES + 25; i++) {
      list = applyNetworkEntry(list, net(`req-${i}`, { startMs: i * 10 }));
    }
    expect(list).toHaveLength(200);
    expect(list[0]?.id).toBe("req-25");
    expect(list.at(-1)?.id).toBe(`req-${MAX_DEVTOOLS_ENTRIES + 24}`);
  });

  test("respects a custom cap and handles cap <= 0", () => {
    let list: NetworkEntry[] = [];
    list = applyNetworkEntry(list, net("a"), 2);
    list = applyNetworkEntry(list, net("b"), 2);
    list = applyNetworkEntry(list, net("c"), 2);
    expect(list.map((e) => e.id)).toEqual(["b", "c"]);
    expect(applyNetworkEntry(list, net("d"), 0)).toEqual([]);
  });
});

describe("applyConsoleEntry", () => {
  test("appends entries and caps at 200 by default", () => {
    let list: ConsoleEntry[] = [];
    for (let i = 0; i < MAX_DEVTOOLS_ENTRIES + 10; i++) {
      list = applyConsoleEntry(list, log(`message-${i}`, { atMs: i }));
    }
    expect(list).toHaveLength(200);
    expect(list[0]?.text).toBe("message-10");
    expect(list.at(-1)?.text).toBe(`message-${MAX_DEVTOOLS_ENTRIES + 9}`);
  });

  test("does not mutate the existing list and respects custom cap", () => {
    const initial = [log("one")];
    const next = applyConsoleEntry(initial, log("two"), 2);
    const trimmed = applyConsoleEntry(next, log("three"), 2);
    expect(initial).toHaveLength(1);
    expect(next.map((e) => e.text)).toEqual(["one", "two"]);
    expect(trimmed.map((e) => e.text)).toEqual(["two", "three"]);
    expect(applyConsoleEntry(trimmed, log("four"), 0)).toEqual([]);
  });
});

describe("applyConsoleBatch", () => {
  test("appends a batch in one pass without mutating input", () => {
    const initial = [log("one"), log("two")];
    const batch = [log("three"), log("four"), log("five")];
    const next = applyConsoleBatch(initial, batch);
    expect(initial.map((e) => e.text)).toEqual(["one", "two"]);
    expect(next.map((e) => e.text)).toEqual(["one", "two", "three", "four", "five"]);
  });

  test("caps at 200 by default and handles batches larger than cap", () => {
    const initial = Array.from({ length: 150 }, (_, i) => log(`old-${i}`, { atMs: i }));
    const batch = Array.from({ length: 80 }, (_, i) => log(`new-${i}`, { atMs: 150 + i }));
    const merged = applyConsoleBatch(initial, batch);
    expect(merged).toHaveLength(MAX_DEVTOOLS_ENTRIES);
    expect(merged[0]?.text).toBe("old-30");
    expect(merged.at(-1)?.text).toBe("new-79");

    const huge = Array.from({ length: 250 }, (_, i) => log(`huge-${i}`));
    const trimmed = applyConsoleBatch(initial, huge);
    expect(trimmed).toHaveLength(MAX_DEVTOOLS_ENTRIES);
    expect(trimmed[0]?.text).toBe("huge-50");
    expect(trimmed.at(-1)?.text).toBe("huge-249");
  });

  test("handles empty batch, custom cap, and cap <= 0", () => {
    const initial = [log("a"), log("b"), log("c")];
    expect(applyConsoleBatch(initial, [], 2).map((e) => e.text)).toEqual(["b", "c"]);
    expect(applyConsoleBatch(initial, [log("d")], 2).map((e) => e.text)).toEqual(["c", "d"]);
    expect(applyConsoleBatch(initial, [log("d")], 0)).toEqual([]);
  });
});

describe("applyNetworkBatch", () => {
  test("upserts existing and newly added ids in place while preserving slot order", () => {
    const initial = [net("req-1", { status: 0, durationMs: 0 }), net("req-2", { status: 200, durationMs: 12 })];
    const batch = [
      net("req-3", { status: 0, durationMs: 0 }),
      net("req-1", { status: 302, durationMs: 40 }),
      net("req-4", { status: 201, durationMs: 18 }),
      net("req-3", { status: 200, durationMs: 55, sizeBytes: 1024 }),
      net("req-1", { status: 200, durationMs: 95, sizeBytes: 2048 }),
    ];

    const updated = applyNetworkBatch(initial, batch);
    expect(updated.map((e) => e.id)).toEqual(["req-1", "req-2", "req-3", "req-4"]);
    expect(updated[0]?.status).toBe(200);
    expect(updated[0]?.durationMs).toBe(95);
    expect(updated[0]?.sizeBytes).toBe(2048);
    expect(updated[2]?.status).toBe(200);
    expect(updated[2]?.sizeBytes).toBe(1024);
    // Original list is not mutated.
    expect(initial[0]?.status).toBe(0);
    expect(initial).toHaveLength(2);
  });

  test("caps at 200 by default and respects custom cap and cap <= 0", () => {
    const initial = Array.from({ length: 180 }, (_, i) => net(`req-${i}`, { startMs: i }));
    const batch = Array.from({ length: 40 }, (_, i) => net(`req-${180 + i}`, { startMs: 180 + i }));
    const updated = applyNetworkBatch(initial, batch);
    expect(updated).toHaveLength(MAX_DEVTOOLS_ENTRIES);
    expect(updated[0]?.id).toBe("req-20");
    expect(updated.at(-1)?.id).toBe("req-219");

    expect(applyNetworkBatch([net("a"), net("b"), net("c")], [], 2).map((e) => e.id)).toEqual(["b", "c"]);
    expect(applyNetworkBatch([net("a")], [net("b"), net("c")], 2).map((e) => e.id)).toEqual(["b", "c"]);
    expect(applyNetworkBatch([net("a")], [net("b")], 0)).toEqual([]);
  });
});

describe("recorder input helpers", () => {
  test("readFrameViewport parses 8-byte header without Blob allocation and validates bounds", () => {
    const valid = new ArrayBuffer(12);
    const view = new DataView(valid);
    view.setUint32(0, 1440);
    view.setUint32(4, 900);
    expect(readFrameViewport(valid)).toEqual({ width: 1440, height: 900 });

    const headerOnly = new ArrayBuffer(8);
    const headerView = new DataView(headerOnly);
    headerView.setUint32(0, 393);
    headerView.setUint32(4, 852);
    expect(readFrameViewport(headerOnly)).toEqual({ width: 393, height: 852 });

    expect(readFrameViewport(new ArrayBuffer(7))).toBeNull();

    const zeroWidth = new ArrayBuffer(8);
    new DataView(zeroWidth).setUint32(4, 900);
    expect(readFrameViewport(zeroWidth)).toBeNull();

    const zeroHeight = new ArrayBuffer(8);
    new DataView(zeroHeight).setUint32(0, 1440);
    expect(readFrameViewport(zeroHeight)).toBeNull();
  });

  test("roundCoord snaps to 0.5px precision and avoids -0", () => {
    expect(roundCoord(12.3456789)).toBe(12.5);
    expect(roundCoord(12.12)).toBe(12);
    expect(roundCoord(12.76)).toBe(13);
    expect(Object.is(roundCoord(-0.01), 0)).toBe(true);
    expect(roundCoord(-3.6)).toBe(-3.5);
  });

  test("sniffImageMime detects PNG, WebP, and falls back to JPEG", () => {
    expect(sniffImageMime(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a]))).toBe("image/png");
    expect(sniffImageMime(new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x00, 0x00]))).toBe("image/webp");
    expect(sniffImageMime(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe("image/jpeg");
    expect(sniffImageMime(new Uint8Array([0x00, 0x01, 0x02, 0x03]))).toBe("image/jpeg");
    expect(sniffImageMime(new Uint8Array([0x89, 0x50, 0x4e]))).toBe("image/jpeg");
    expect(sniffImageMime(new Uint8Array())).toBe("image/jpeg");
  });

  test("readFrame decodes viewport header and sniffs PNG, WebP, and JPEG payloads", () => {
    const buildFrame = (width: number, height: number, payload: number[]): ArrayBuffer => {
      const buf = new ArrayBuffer(8 + payload.length);
      const view = new DataView(buf);
      view.setUint32(0, width);
      view.setUint32(4, height);
      new Uint8Array(buf, 8).set(payload);
      return buf;
    };

    const png = readFrame(buildFrame(1280, 720, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
    expect(png?.viewport).toEqual({ width: 1280, height: 720 });
    expect(png?.jpeg.type).toBe("image/png");
    expect(png?.jpeg.size).toBe(8);

    const webp = readFrame(buildFrame(1440, 900, [0x52, 0x49, 0x46, 0x46, 0x24, 0x00]));
    expect(webp?.viewport).toEqual({ width: 1440, height: 900 });
    expect(webp?.jpeg.type).toBe("image/webp");
    expect(webp?.jpeg.size).toBe(6);

    const jpeg = readFrame(buildFrame(800, 600, [0xff, 0xd8, 0xff, 0xe0, 0x00]));
    expect(jpeg?.viewport).toEqual({ width: 800, height: 600 });
    expect(jpeg?.jpeg.type).toBe("image/jpeg");
    expect(jpeg?.jpeg.size).toBe(5);

    expect(readFrame(new ArrayBuffer(8))).toBeNull();
    expect(readFrame(new ArrayBuffer(4))).toBeNull();
  });
});

describe("buildCurlCommand", () => {
  test("quotes method, URL, and request headers safely, places -- before URL, and skips HTTP/2 pseudo-headers", () => {
    const entry = net("req-curl", {
      method: "post",
      url: "https://api.example.com/v1/items?q=o'reilly&x=$(whoami)",
      requestHeaders: [
        [":method", "POST"],
        [":authority", "api.example.com"],
        ["Accept", "application/json"],
        ["X-Custom", "it's `quoted` ; rm -rf /"],
      ],
    });
    const cmd = buildCurlCommand(entry);
    expect(cmd).toBe(
      "curl -X 'POST' -H 'Accept: application/json' -H 'X-Custom: it'\\''s `quoted` ; rm -rf /' -- 'https://api.example.com/v1/items?q=o'\\''reilly&x=$(whoami)'",
    );
  });

  test("strips ASCII control characters and skips headers with CR/LF/NUL or empty names", () => {
    const entry = net("req-ctrl", {
      method: "get\r\n\x00",
      url: "https://example.com/path\r\n?x=1\x00\x1f\x7f",
      requestHeaders: [
        ["X-Injected\r\nEvil", "nope"],
        ["X-Null\x00Name", "nope"],
        ["\x01\x02\x7f", "nope"],
        ["\x01:path", "/secret"],
        ["X-Clean", "ok\r\nX-Smuggled: bad\x00\x7f"],
      ],
    });
    expect(buildCurlCommand(entry)).toBe(
      "curl -X 'GET' -H 'X-Clean: okX-Smuggled: bad' -- 'https://example.com/path?x=1'",
    );
  });

  test("places -- before a URL starting with a hyphen so curl never parses it as a flag", () => {
    const entry = net("req-dash", {
      method: "GET",
      url: "-K/etc/passwd",
      requestHeaders: [["Accept", "*/*"]],
    });
    expect(buildCurlCommand(entry)).toBe("curl -X 'GET' -H 'Accept: */*' -- '-K/etc/passwd'");
  });

  test("shellSingleQuote escapes embedded single quotes", () => {
    expect(shellSingleQuote("simple")).toBe("'simple'");
    expect(shellSingleQuote("a'b'c")).toBe("'a'\\''b'\\''c'");
  });
});

describe("normalizeNavigationUrl", () => {
  test("auto-prefixes https:// for public domains and http:// for bare local host:port", () => {
    expect(normalizeNavigationUrl("example.com")).toBe("https://example.com/");
    expect(normalizeNavigationUrl("  shop.example.com/cart?item=1  ")).toBe("https://shop.example.com/cart?item=1");
    expect(normalizeNavigationUrl("//docs.example.com/guide")).toBe("https://docs.example.com/guide");
    expect(normalizeNavigationUrl("localhost:3000")).toBe("http://localhost:3000/");
    expect(normalizeNavigationUrl("localhost:3000/login")).toBe("http://localhost:3000/login");
    expect(normalizeNavigationUrl("127.0.0.1:8080/api")).toBe("http://127.0.0.1:8080/api");
    expect(normalizeNavigationUrl("app.local:5173")).toBe("http://app.local:5173/");
  });

  test("preserves valid http:// and https:// URLs", () => {
    expect(normalizeNavigationUrl("http://localhost:3000/login")).toBe("http://localhost:3000/login");
    expect(normalizeNavigationUrl("https://app.example.com:8443/a/b")).toBe("https://app.example.com:8443/a/b");
  });

  test("rejects dangerous or unsupported schemes and malformed inputs", () => {
    expect(normalizeNavigationUrl("javascript:alert(1)")).toBeNull();
    expect(normalizeNavigationUrl("JAVASCRIPT:void(0)")).toBeNull();
    expect(normalizeNavigationUrl("file:///etc/passwd")).toBeNull();
    expect(normalizeNavigationUrl("data:text/html,<h1>hi</h1>")).toBeNull();
    expect(normalizeNavigationUrl("chrome://settings")).toBeNull();
    expect(normalizeNavigationUrl("about:blank")).toBeNull();
    expect(normalizeNavigationUrl("ftp://files.example.com")).toBeNull();
    expect(normalizeNavigationUrl("")).toBeNull();
    expect(normalizeNavigationUrl("   ")).toBeNull();
    expect(normalizeNavigationUrl("https://example.com/\nfoo")).toBeNull();
    expect(normalizeNavigationUrl(`https://example.com/${"a".repeat(2050)}`)).toBeNull();
  });
});

describe("presets and network status helpers", () => {
  test("includes curated device, geolocation, locale, and timezone presets", () => {
    expect(DEVICE_PRESETS.map((p) => p.id)).toEqual(["desktop", "laptop", "iphone-15-pro", "pixel-8", "ipad-air"]);
    expect(GEOLOCATION_PRESETS.map((p) => p.id)).toEqual([
      "new-york",
      "london",
      "tokyo",
      "sydney",
      "frankfurt",
      "sao-paulo",
    ]);
    expect(LOCALE_PRESETS.map((p) => p.value)).toContain("ja-JP");
    expect(TIMEZONE_PRESETS.map((p) => p.value)).toContain("Asia/Tokyo");
    expect(findDevicePreset({ width: 852, height: 393 })?.id).toBe("iphone-15-pro");
    expect(geolocationLabel({ latitude: 35.6762, longitude: 139.6503 })).toBe("Tokyo");
    expect(geolocationLabel({ latitude: 12.3456, longitude: -45.6789 })).toBe("12.35, -45.68");
  });

  test("distinguishes pending vs failed vs succeeded network entries", () => {
    const pending = net("p", { status: 0, durationMs: 0 });
    const failed = net("f", { status: 0, durationMs: 50, failure: "net::ERR_CONNECTION_REFUSED" });
    const err404 = net("e4", { status: 404, durationMs: 20 });
    const err500 = net("e5", { status: 500, durationMs: 20 });
    const ok = net("ok", { status: 200, durationMs: 20 });

    expect(isNetworkPending(pending)).toBe(true);
    expect(isNetworkError(pending)).toBe(false);
    expect(isNetworkPending(failed)).toBe(false);
    expect(isNetworkError(failed)).toBe(true);
    expect(isNetworkError(err404)).toBe(true);
    expect(isNetworkError(err500)).toBe(true);
    expect(isNetworkError(ok)).toBe(false);
  });
});
