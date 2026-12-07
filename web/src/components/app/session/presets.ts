import type { Schemas } from "#/api/client";

export type ConsoleEntry = Schemas["ConsoleEntry"];
export type NetworkEntry = Schemas["NetworkEntry"];
export type EmulationState = Schemas["EmulationState"];
export type SetEmulation = Schemas["SetEmulation"];
export type ColorScheme = Schemas["ColorScheme"];
export type Geolocation = Schemas["Geolocation"];
export type DeviceScreen = Schemas["DeviceScreen"];
export type Viewport = Schemas["Viewport"];

/** Client-side ring buffer capacity matching the server's live DevTools snapshots. */
export const MAX_DEVTOOLS_ENTRIES = 200;

/** Longest URL accepted by live chrome navigation commands. */
export const MAX_NAVIGATE_URL = 2048;

export type DeviceKind = "desktop" | "laptop" | "phone" | "tablet";

export type DevicePreset = {
  id: string;
  label: string;
  shortLabel: string;
  kind: DeviceKind;
  viewport: Viewport;
  screen: DeviceScreen;
  userAgent?: string;
  /** Device name prefixes to match against the runner's device catalog when starting a session. */
  deviceMatchers?: readonly string[];
};

/** Curated BrowserStack-grade device & viewport presets shared by live controls and New Session. */
export const DEVICE_PRESETS: readonly DevicePreset[] = [
  {
    id: "desktop",
    label: "Desktop 1440×900",
    shortLabel: "Desktop",
    kind: "desktop",
    viewport: { width: 1440, height: 900 },
    screen: { scaleFactor: 1, mobile: false, touch: false },
  },
  {
    id: "laptop",
    label: "Laptop 1280×720",
    shortLabel: "Laptop",
    kind: "laptop",
    viewport: { width: 1280, height: 720 },
    screen: { scaleFactor: 1, mobile: false, touch: false },
  },
  {
    id: "iphone-15-pro",
    label: "iPhone 15 Pro",
    shortLabel: "iPhone 15 Pro",
    kind: "phone",
    viewport: { width: 393, height: 852 },
    screen: { scaleFactor: 3, mobile: true, touch: true },
    userAgent:
      "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
    deviceMatchers: ["iPhone 15 Pro", "iPhone 15", "iPhone 14"],
  },
  {
    id: "pixel-8",
    label: "Pixel 8",
    shortLabel: "Pixel 8",
    kind: "phone",
    viewport: { width: 412, height: 915 },
    screen: { scaleFactor: 2.625, mobile: true, touch: true },
    userAgent:
      "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.6422.165 Mobile Safari/537.36",
    deviceMatchers: ["Pixel 8", "Pixel 7", "Pixel 5"],
  },
  {
    id: "ipad-air",
    label: "iPad Air",
    shortLabel: "iPad Air",
    kind: "tablet",
    viewport: { width: 820, height: 1180 },
    screen: { scaleFactor: 2, mobile: true, touch: true },
    userAgent:
      "Mozilla/5.0 (iPad; CPU OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
    deviceMatchers: ["iPad Air", "iPad (gen 7)", "iPad Pro 11", "iPad Mini", "iPad"],
  },
];

export function matchDeviceName(preset: DevicePreset, available: readonly { name: string }[]): string | undefined {
  if (!preset.deviceMatchers) return undefined;
  for (const matcher of preset.deviceMatchers) {
    const exact = available.find((d) => d.name === matcher);
    if (exact) return exact.name;
  }
  for (const matcher of preset.deviceMatchers) {
    const partial = available.find(
      (d) => !d.name.endsWith(" landscape") && d.name.toLowerCase().startsWith(matcher.toLowerCase()),
    );
    if (partial) return partial.name;
  }
  return undefined;
}

export function findDevicePreset(
  viewport: Viewport | null | undefined,
  device?: string | null,
): DevicePreset | undefined {
  if (device) {
    const byName = DEVICE_PRESETS.find(
      (preset) => preset.label.toLowerCase() === device.toLowerCase() || preset.shortLabel === device,
    );
    if (byName) return byName;
  }
  if (!viewport) return undefined;
  return DEVICE_PRESETS.find(
    (preset) =>
      (preset.viewport.width === viewport.width && preset.viewport.height === viewport.height) ||
      (preset.viewport.width === viewport.height && preset.viewport.height === viewport.width),
  );
}

export type GeolocationPreset = {
  id: string;
  label: string;
  latitude: number;
  longitude: number;
};

export const GEOLOCATION_PRESETS: readonly GeolocationPreset[] = [
  { id: "new-york", label: "New York", latitude: 40.7128, longitude: -74.006 },
  { id: "london", label: "London", latitude: 51.5074, longitude: -0.1278 },
  { id: "tokyo", label: "Tokyo", latitude: 35.6762, longitude: 139.6503 },
  { id: "sydney", label: "Sydney", latitude: -33.8688, longitude: 151.2093 },
  { id: "frankfurt", label: "Frankfurt", latitude: 50.1109, longitude: 8.6821 },
  { id: "sao-paulo", label: "São Paulo", latitude: -23.5505, longitude: -46.6333 },
];

export function matchGeolocationPreset(geo: Geolocation | null | undefined): GeolocationPreset | undefined {
  if (!geo) return undefined;
  return GEOLOCATION_PRESETS.find(
    (preset) => Math.abs(preset.latitude - geo.latitude) < 0.01 && Math.abs(preset.longitude - geo.longitude) < 0.01,
  );
}

export function geolocationLabel(geo: Geolocation | null | undefined): string | undefined {
  if (!geo) return undefined;
  const matched = matchGeolocationPreset(geo);
  if (matched) return matched.label;
  return `${geo.latitude.toFixed(2)}, ${geo.longitude.toFixed(2)}`;
}

export const LOCALE_PRESETS: readonly { value: string; label: string }[] = [
  { value: "en-US", label: "en-US — English (US)" },
  { value: "en-GB", label: "en-GB — English (UK)" },
  { value: "de-DE", label: "de-DE — German (Germany)" },
  { value: "fr-FR", label: "fr-FR — French (France)" },
  { value: "ja-JP", label: "ja-JP — Japanese (Japan)" },
  { value: "ar-SA", label: "ar-SA — Arabic (Saudi Arabia)" },
  { value: "es-ES", label: "es-ES — Spanish (Spain)" },
];

export const TIMEZONE_PRESETS: readonly { value: string; label: string }[] = [
  { value: "UTC", label: "UTC" },
  { value: "America/New_York", label: "America/New_York" },
  { value: "Europe/London", label: "Europe/London" },
  { value: "Europe/Berlin", label: "Europe/Berlin" },
  { value: "Asia/Tokyo", label: "Asia/Tokyo" },
  { value: "Australia/Sydney", label: "Australia/Sydney" },
];

/**
 * Upserts a live network entry by `id` in place (so pending → redirected → finished
 * updates preserve row order) and caps the list to the newest `cap` entries.
 */
export function applyNetworkEntry(
  list: readonly NetworkEntry[],
  entry: NetworkEntry,
  cap = MAX_DEVTOOLS_ENTRIES,
): NetworkEntry[] {
  if (cap <= 0) return [];
  const index = list.findIndex((item) => item.id === entry.id);
  const next = index >= 0 ? list.map((item, i) => (i === index ? entry : item)) : [...list, entry];
  return next.length > cap ? next.slice(next.length - cap) : next;
}

/**
 * Upserts a batch of live network entries by `id` in a single Map-backed pass
 * (preserving slot order across pending → redirected → finished updates) and
 * caps the list to the newest `cap` entries.
 */
export function applyNetworkBatch(
  list: readonly NetworkEntry[],
  entries: readonly NetworkEntry[],
  cap = MAX_DEVTOOLS_ENTRIES,
): NetworkEntry[] {
  if (cap <= 0) return [];
  if (entries.length === 0) return list.length > cap ? list.slice(list.length - cap) : list.slice();
  const next = list.slice();
  const indexById = new Map<string, number>();
  for (let i = 0; i < next.length; i++) indexById.set(next[i].id, i);
  for (const entry of entries) {
    const existing = indexById.get(entry.id);
    if (existing !== undefined) {
      next[existing] = entry;
    } else {
      indexById.set(entry.id, next.length);
      next.push(entry);
    }
  }
  return next.length > cap ? next.slice(next.length - cap) : next;
}

/** Appends a live console entry and caps the list to the newest `cap` entries. */
export function applyConsoleEntry(
  list: readonly ConsoleEntry[],
  entry: ConsoleEntry,
  cap = MAX_DEVTOOLS_ENTRIES,
): ConsoleEntry[] {
  if (cap <= 0) return [];
  const next = [...list, entry];
  return next.length > cap ? next.slice(next.length - cap) : next;
}

/** Appends a batch of live console entries in a single allocation and caps to the newest `cap` entries. */
export function applyConsoleBatch(
  list: readonly ConsoleEntry[],
  entries: readonly ConsoleEntry[],
  cap = MAX_DEVTOOLS_ENTRIES,
): ConsoleEntry[] {
  if (cap <= 0) return [];
  if (entries.length === 0) return list.length > cap ? list.slice(list.length - cap) : list.slice();
  if (entries.length >= cap) return entries.slice(entries.length - cap);
  const total = list.length + entries.length;
  const drop = total > cap ? total - cap : 0;
  const keep = list.length - drop;
  return Array.from({ length: keep + entries.length }, (_, i) => (i < keep ? list[drop + i] : entries[i - keep]));
}

/** Single-quote escapes a string for safe POSIX shell arguments (`'` → `'\''`). */
export function shellSingleQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

function stripControlChars(value: string): string {
  let out = "";
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code > 0x1f && code !== 0x7f) out += value[i];
  }
  return out;
}

function hasHeaderBreakChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code === 0x00 || code === 0x0a || code === 0x0d) return true;
  }
  return false;
}

/**
 * Builds a POSIX-shell-safe `curl` command from a captured network request,
 * stripping ASCII control characters, single-quote escaping method, URL, and
 * request headers, and terminating flags with `--` before the URL argument.
 */
export function buildCurlCommand(entry: NetworkEntry): string {
  const method = stripControlChars(entry.method).toUpperCase() || "GET";
  const url = stripControlChars(entry.url);
  const parts: string[] = ["curl", "-X", shellSingleQuote(method)];
  for (const [name, value] of entry.requestHeaders ?? []) {
    // Skip HTTP/2 pseudo-headers and headers whose name contains CR/LF/NUL or becomes empty.
    if (!name || hasHeaderBreakChar(name)) continue;
    const cleanName = stripControlChars(name);
    if (!cleanName || cleanName.startsWith(":")) continue;
    const cleanValue = stripControlChars(value);
    parts.push("-H", shellSingleQuote(`${cleanName}: ${cleanValue}`));
  }
  parts.push("--", shellSingleQuote(url));
  return parts.join(" ");
}

// Matches an explicit URI scheme (e.g. `https://`, `javascript:`, `file:`) without
// mistaking a bare `host:port` like `localhost:3000/login` for a scheme.
const HAS_SCHEME = /^[a-zA-Z][a-zA-Z0-9+.-]*:(?![0-9]+(?:[/?#]|$))/;
const LOCAL_BARE_HOST =
  /^(?:localhost|127(?:\.\d{1,3}){3}|0\.0\.0\.0|\[::1\]|[^/?#:]*\.(?:local|localhost|test|internal)|10(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2})(?::\d+)?(?:[/?#]|$)/i;

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

/**
 * Normalizes a URL typed into the live address bar:
 * - Auto-prefixes `https://` when no scheme is provided.
 * - Allows only `http://` and `https://` URLs with a non-empty host.
 * - Rejects `javascript:`, `file:`, `data:`, `chrome:`, control chars, or oversized URLs.
 */
export function normalizeNavigationUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > MAX_NAVIGATE_URL || hasControlChar(trimmed)) return null;
  let candidate: string;
  if (HAS_SCHEME.test(trimmed)) {
    candidate = trimmed;
  } else if (trimmed.startsWith("//")) {
    candidate = `https:${trimmed}`;
  } else if (LOCAL_BARE_HOST.test(trimmed)) {
    candidate = `http://${trimmed}`;
  } else {
    candidate = `https://${trimmed}`;
  }
  if (!URL.canParse(candidate)) return null;
  const parsed = new URL(candidate);
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  if (!parsed.hostname) return null;
  const normalized = parsed.toString();
  return normalized.length <= MAX_NAVIGATE_URL ? normalized : null;
}

/** Whether a live network entry represents a failure (4xx/5xx or failed transport, ignoring pending). */
export function isNetworkError(entry: NetworkEntry): boolean {
  if (entry.status >= 400) return true;
  if (entry.status === 0 && Boolean(entry.failure)) return true;
  return false;
}

/** Whether a live network entry is still in flight (no status and no failure yet). */
export function isNetworkPending(entry: NetworkEntry): boolean {
  return entry.status === 0 && !entry.failure && entry.durationMs === 0;
}
