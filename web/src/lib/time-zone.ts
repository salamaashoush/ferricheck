const wallClocks = new Map<string, Intl.DateTimeFormat>();

function wallClock(timeZone: string): Intl.DateTimeFormat {
  let format = wallClocks.get(timeZone);
  if (!format) {
    format = new Intl.DateTimeFormat("en-CA", {
      timeZone,
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hourCycle: "h23",
    });
    wallClocks.set(timeZone, format);
  }
  return format;
}

/** The instant as a clock in `timeZone` shows it, in the `datetime-local` input's `YYYY-MM-DDTHH:mm`. */
export function toZonedInput(instant: string | Date, timeZone: string): string {
  const parts = Object.fromEntries(
    wallClock(timeZone)
      .formatToParts(new Date(instant))
      .map((part) => [part.type, part.value]),
  );
  return `${parts.year}-${parts.month}-${parts.day}T${parts.hour}:${parts.minute}`;
}

/** How far `timeZone`'s clocks are ahead of UTC at `instant`, in milliseconds. */
function offset(instant: number, timeZone: string): number {
  const minute = Math.floor(instant / 60_000) * 60_000;
  return Date.parse(`${toZonedInput(new Date(minute), timeZone)}:00Z`) - minute;
}

/** The instant a `datetime-local` value names when read in `timeZone`, as an ISO string. */
export function fromZonedInput(local: string, timeZone: string): string {
  const asUtc = Date.parse(`${local}:00Z`);
  // The offset is looked up twice: across a daylight saving change the
  // offset at the first guess is not the one at the answer.
  const guess = asUtc - offset(asUtc, timeZone);
  return new Date(asUtc - offset(guess, timeZone)).toISOString();
}

/** The browser's own zone, or UTC where it cannot say. */
export function localTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
}

export function timeZones(): string[] {
  const zones = Intl.supportedValuesOf("timeZone");
  return zones.includes("UTC") ? zones : ["UTC", ...zones];
}

let supported: ReadonlySet<string> | undefined;

/**
 * `value` when it names a zone this runtime supports, else undefined. A
 * zone from outside (a cookie) passes here before Intl sees it: Intl throws
 * on anything else, and formatters are cached per zone.
 */
export function supportedTimeZone(value: string | null | undefined): string | undefined {
  if (!value) return undefined;
  supported ??= new Set(timeZones());
  return supported.has(value) ? value : undefined;
}
