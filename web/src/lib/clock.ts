import { createIsomorphicFn } from "@tanstack/react-start";
import { setClockSource } from "#/lib/format";
import type { Clock } from "#/lib/format";
import { cookie } from "#/lib/session";
import { localTimeZone, supportedTimeZone } from "#/lib/time-zone";

/** How a person reads times, kept in this browser: their own zone or UTC, a 12- or 24-hour clock. */
export type ClockPreference = { zone: "local" | "utc"; hours: "12" | "24" };

const PREFERENCE = "clock";
/** The browser's own zone, so the server renders "local" in it rather than in its own. */
const ZONE = "tz";
const YEAR = 31_536_000;

export function clockPreference(): ClockPreference {
  const [zone, hours] = (cookie(PREFERENCE) ?? "").split(".");
  return { zone: zone === "utc" ? "utc" : "local", hours: hours === "24" ? "24" : "12" };
}

function write(name: string, value: string) {
  document.cookie = `${name}=${encodeURIComponent(value)}; path=/; max-age=${YEAR}; samesite=lax`;
}

let changes = 0;
const listeners = new Set<() => void>();

/** For `useSyncExternalStore`: a count of preference changes in this tab. */
export const clockChanges = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  current: () => changes,
  server: () => 0,
};

export function saveClockPreference(preference: ClockPreference) {
  write(PREFERENCE, `${preference.zone}.${preference.hours}`);
  changes++;
  for (const listener of listeners) listener();
}

/** Records this browser's zone for the server's next render, when it changed. */
export function rememberTimeZone() {
  const zone = localTimeZone();
  if (cookie(ZONE) !== zone) write(ZONE, zone);
}

const ownZone = createIsomorphicFn()
  .server(() => supportedTimeZone(cookie(ZONE)))
  .client(() => localTimeZone());

function resolve(): Clock {
  const preference = clockPreference();
  return {
    timeZone: preference.zone === "utc" ? "UTC" : ownZone(),
    hour12: preference.hours === "12",
  };
}

/** Points every formatter at the reader's clock; called wherever the router starts. */
export function installReadersClock() {
  setClockSource(resolve);
}
