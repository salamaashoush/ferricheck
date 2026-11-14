const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
const dateTime = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });
const time = new Intl.DateTimeFormat("en", { timeStyle: "short" });
const date = new Intl.DateTimeFormat("en", { dateStyle: "medium" });
const compact = new Intl.DateTimeFormat("en", { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
const precise = new Intl.DateTimeFormat("en", {
  dateStyle: "medium",
  timeStyle: "long",
});
const number = new Intl.NumberFormat("en");

const STEPS: [Intl.RelativeTimeFormatUnit, number][] = [
  ["second", 60],
  ["minute", 60],
  ["hour", 24],
  ["day", 30],
  ["month", 12],
  ["year", Infinity],
];

/** "3 minutes ago", "in 2 hours". */
export function ago(iso: string | null | undefined, now = Date.now()): string {
  if (!iso) return "never";
  let value = (new Date(iso).getTime() - now) / 1000;
  for (const [unit, size] of STEPS) {
    if (Math.abs(value) < size) return relative.format(Math.round(value), unit);
    value /= size;
  }
  return dateTime.format(new Date(iso));
}

const zoned = new Map<string, Intl.DateTimeFormat>();

/**
 * "Oct 29, 2026, 1:35 PM", in the reader's time zone, or with `timeZone`
 * in that one and naming it ("1:35 PM CET"), as a status page shows times.
 */
export function when(iso: string | null | undefined, timeZone?: string): string {
  if (!iso) return "—";
  if (!timeZone) return dateTime.format(new Date(iso));
  let format = zoned.get(timeZone);
  if (!format) {
    format = new Intl.DateTimeFormat("en", {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
      timeZone,
      timeZoneName: "short",
    });
    zoned.set(timeZone, format);
  }
  return format.format(new Date(iso));
}

/** "Oct 29, 2026": a day, for what is decided to the day, such as an expiry. */
export function day(iso: string): string {
  return date.format(new Date(iso));
}

/** "Oct 29, 1:35 PM": a time in a log row, where the year is this one. */
export function stamp(iso: string): string {
  return compact.format(new Date(iso));
}

/** "Oct 29, 2026, 1:35:02 PM GMT+3": a record's own time, to the second and with its zone. */
export function exact(iso: string): string {
  return precise.format(new Date(iso));
}

export function clock(iso: string): string {
  return time.format(new Date(iso));
}

/** 850 ms, 1.2 s, 2 min 5 s, 3 h 40 min, 2 d 4 h. */
export function ms(value: number | null | undefined): string {
  if (value == null) return "—";
  if (value < 1000) return `${Math.round(value)} ms`;
  if (value < 60_000) return `${(value / 1000).toFixed(value < 10_000 ? 2 : 1)} s`;
  const pair = (big: number, bigUnit: string, small: number, smallUnit: string) =>
    small ? `${big} ${bigUnit} ${small} ${smallUnit}` : `${big} ${bigUnit}`;
  if (value < 3_600_000) return pair(Math.floor(value / 60_000), "min", Math.floor((value % 60_000) / 1000), "s");
  if (value < 86_400_000)
    return pair(Math.floor(value / 3_600_000), "h", Math.floor((value % 3_600_000) / 60_000), "min");
  return pair(Math.floor(value / 86_400_000), "d", Math.floor((value % 86_400_000) / 3_600_000), "h");
}

/** A position in a recording, in the unit its length is shown in, so the
 * readout never mixes units as it plays: "0.00 s" of "3.08 s", "45 s" of
 * "2 min 5 s". */
export function playhead(seconds: number, length: number): string {
  if (length < 60) return `${seconds.toFixed(2)} s`;
  const whole = Math.floor(seconds);
  return whole < 60 ? `${whole} s` : ms(whole * 1000);
}

/** 99.95%, keeping enough digits that 99.99 and 100 read differently, and
 * truncated, so 99.996 is never shown as 100. */
export function percent(value: number | null | undefined): string {
  if (value == null) return "—";
  if (value >= 100) return "100%";
  const digits = value >= 99 ? 2 : 1;
  const scale = 10 ** digits;
  // The epsilon keeps 99.29, stored as 99.28999…, from truncating to 99.28.
  return `${(Math.floor(value * scale + 1e-9) / scale).toFixed(digits)}%`;
}

/** A share of pixels as a percentage with two decimals: "1.24%", "under
 * 0.01%" when something differs but too little to show, "0%" when nothing. */
export function share(ratio: number | null | undefined): string {
  if (ratio == null) return "";
  if (ratio <= 0) return "0%";
  const value = ratio * 100;
  if (value < 0.01) return "under 0.01%";
  return `${value.toFixed(2)}%`;
}

export function count(value: number): string {
  return number.format(value);
}

/** "every 5 minutes". */
export function interval(seconds: number): string {
  if (seconds % 86_400 === 0) return seconds === 86_400 ? "daily" : `every ${seconds / 86_400} days`;
  if (seconds % 3600 === 0) return seconds === 3600 ? "hourly" : `every ${seconds / 3600} hours`;
  if (seconds % 60 === 0) return seconds === 60 ? "every minute" : `every ${seconds / 60} minutes`;
  return `every ${seconds} seconds`;
}

/** Wall-clock time to the whole second: 0 s, 42 s, 2 min 5 s, 3 h 40 min. */
export function seconds(value: number): string {
  const whole = Math.max(0, Math.floor(value / 1000)) * 1000;
  return whole < 60_000 ? `${whole / 1000} s` : ms(whole);
}

/**
 * How long something lasted, or has lasted so far when `to` is empty, to the
 * whole second: a span measured between two clocks is never exact enough
 * for milliseconds to mean anything.
 */
export function duration(from: string, to: string | null | undefined, now = Date.now()): string {
  const end = to ? Date.parse(to) : now;
  const span = end - Date.parse(from);
  if (span < 1000) return to ? "under 1 s" : "just now";
  return seconds(span);
}
