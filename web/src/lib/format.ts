import { supportedTimeZone } from "#/lib/time-zone";
const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
const number = new Intl.NumberFormat("en");

/**
 * How the reader wants times: in their own zone or in UTC, on a 12- or
 * 24-hour clock. `timeZone` undefined is the runtime's own zone.
 */
export type Clock = { timeZone?: string; hour12: boolean };

let current: () => Clock = () => ({ hour12: true });

/**
 * Where every formatter below reads the reader's clock from. The app points
 * it at the clock cookie once, so the server renders a request in the same
 * zone and hour cycle the browser then hydrates with.
 */
export function setClockSource(source: () => Clock) {
  current = source;
}

const MONTHS_LONG = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];
const MONTHS = MONTHS_LONG.map((name) => name.slice(0, 3));
const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

const weekdayOf = (year: number, month: number, day: number) => new Date(Date.UTC(year, month - 1, day)).getUTCDay();

type Fields = { year: number; month: number; day: number; hour: number; minute: number; second: number; zone: string };

const readers = new Map<string, Intl.DateTimeFormat>();

/**
 * An instant's calendar and clock fields in `timeZone`. Only numbers come
 * from Intl: the words and punctuation are written here, because the
 * server's ICU and the browser's join them differently ("Nov 14 at 5:45 PM"
 * against "Nov 14, 5:45 PM"), and a server-rendered time must match the one
 * the browser hydrates.
 */
function fields(instant: Date, requested: string | undefined): Fields {
  // Only supported zones reach Intl and the cache; anything else reads in the runtime's zone.
  const timeZone = supportedTimeZone(requested);
  const key = timeZone ?? "";
  let reader = readers.get(key);
  if (!reader) {
    reader = new Intl.DateTimeFormat("en-US", {
      timeZone,
      year: "numeric",
      month: "numeric",
      day: "numeric",
      hour: "numeric",
      minute: "numeric",
      second: "numeric",
      hourCycle: "h23",
      timeZoneName: "short",
    });
    readers.set(key, reader);
  }
  const parts = Object.fromEntries(reader.formatToParts(instant).map((part) => [part.type, part.value]));
  return {
    year: Number(parts.year),
    month: Number(parts.month),
    day: Number(parts.day),
    hour: Number(parts.hour) % 24,
    minute: Number(parts.minute),
    second: Number(parts.second),
    zone: parts.timeZoneName ?? "",
  };
}

const pad = (value: number) => String(value).padStart(2, "0");

function hm(f: Pick<Fields, "hour" | "minute" | "second">, hour12: boolean, withSeconds = false): string {
  const tail = `${pad(f.minute)}${withSeconds ? `:${pad(f.second)}` : ""}`;
  if (!hour12) return `${pad(f.hour)}:${tail}`;
  return `${f.hour % 12 || 12}:${tail} ${f.hour < 12 ? "AM" : "PM"}`;
}

const monthDay = (f: Fields) => `${MONTHS[f.month - 1]} ${f.day}`;

function at(iso: string | Date, timeZone?: string) {
  const clock = current();
  return { f: fields(new Date(iso), timeZone ?? clock.timeZone), hour12: clock.hour12 };
}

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
  return when(iso);
}

/**
 * "Oct 29, 2026, 1:35 PM" on the reader's clock, or with `timeZone` in that
 * zone and naming it ("Oct 29, 2026, 1:35 PM CET"), as a status page shows
 * times to every reader alike.
 */
export function when(iso: string | null | undefined, timeZone?: string): string {
  if (!iso) return "—";
  const { f, hour12 } = at(iso, timeZone);
  return `${monthDay(f)}, ${f.year}, ${hm(f, hour12)}${timeZone ? ` ${f.zone}` : ""}`;
}

/** "Oct 29, 2026": a day, for what is decided to the day, such as an expiry. */
export function day(iso: string): string {
  const { f } = at(iso);
  return `${monthDay(f)}, ${f.year}`;
}

/** "Oct 29, 1:35 PM": a time in a log row, where the year is this one. */
export function stamp(iso: string): string {
  const { f, hour12 } = at(iso);
  return `${monthDay(f)}, ${hm(f, hour12)}`;
}

/** "Oct 29, 2026, 1:35:02 PM GMT+3": a record's own time, to the second and with its zone. */
export function exact(iso: string): string {
  const { f, hour12 } = at(iso);
  return `${monthDay(f)}, ${f.year}, ${hm(f, hour12, true)} ${f.zone}`;
}

/** "1:35 PM", or "13:35" on a 24-hour clock. */
export function clock(iso: string): string {
  const { f, hour12 } = at(iso);
  return hm(f, hour12);
}

/** A chart axis tick: "13:00" or "1 PM" within a day, "Oct 29" across days. */
export function tick(iso: string, daily: boolean): string {
  const { f, hour12 } = at(iso);
  if (daily) return monthDay(f);
  if (!hour12) return `${pad(f.hour)}:${pad(f.minute)}`;
  const hour = `${f.hour % 12 || 12}${f.minute ? `:${pad(f.minute)}` : ""}`;
  return `${hour} ${f.hour < 12 ? "AM" : "PM"}`;
}

/** "Oct 29": the day of an instant on the reader's clock, where the year goes without saying. */
export function shortDay(iso: string): string {
  return monthDay(at(iso).f);
}

/** "Mon, Nov 2, 6:00 PM": a shift's start or end, in `timeZone` when the schedule has one. */
export function shiftTime(iso: string, timeZone?: string): string {
  const { f, hour12 } = at(iso, timeZone);
  return `${WEEKDAYS[weekdayOf(f.year, f.month, f.day)]!.slice(0, 3)}, ${monthDay(f)}, ${hm(f, hour12)}`;
}

/** "Oct 29, 2026, 1:35 PM" in `timeZone`, for a sentence that names the zone itself. */
export function inZone(iso: string, timeZone: string): string {
  const { f, hour12 } = at(iso, timeZone);
  return `${monthDay(f)}, ${f.year}, ${hm(f, hour12)}`;
}

/** "October 2026": the month of `YYYY-MM`, or of an instant in `timeZone`. */
export function month(value: string, timeZone?: string): string {
  if (/^\d{4}-\d{2}$/.test(value)) {
    const [y, m] = value.split("-").map(Number);
    return `${MONTHS_LONG[m! - 1]} ${y}`;
  }
  const { f } = at(value, timeZone);
  return `${MONTHS_LONG[f.month - 1]} ${f.year}`;
}

/** "Tuesday": the weekday of a wall-clock `YYYY-MM-DD…`. */
export function weekday(local: string): string {
  const [y, m, d] = local.slice(0, 10).split("-").map(Number);
  return WEEKDAYS[weekdayOf(y!, m!, d!)]!;
}

/** "2:00 AM" or "02:00": a wall-clock `HH:mm` on the reader's hour cycle. */
export function timeOfDay(hhmm: string): string {
  const [hour, minute] = hhmm.split(":").map(Number);
  return hm({ hour: hour!, minute: minute!, second: 0 }, current().hour12);
}

/**
 * A calendar day the API names as `YYYY-MM-DD` ("Oct 29", or "Oct 29, 2026"
 * with `year`): a date, not an instant, so no time zone moves it.
 */
export function calendarDay(value: string, { year = false }: { year?: boolean } = {}): string {
  const [y, m, d] = value.slice(0, 10).split("-").map(Number);
  const text = `${MONTHS[(m ?? 1) - 1]} ${d}`;
  return year ? `${text}, ${y}` : text;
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

const usd = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });

/** "$1.25" from 125. */
export function dollars(cents: number): string {
  return usd.format(cents / 100);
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
