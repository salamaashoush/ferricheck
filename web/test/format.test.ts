import { afterEach, describe, expect, test } from "bun:test";
import {
  ago,
  calendarDay,
  clock,
  count,
  day,
  duration,
  exact,
  inZone,
  interval,
  month,
  ms,
  percent,
  playhead,
  seconds,
  setClockSource,
  share,
  shiftTime,
  shortDay,
  stamp,
  tick,
  timeOfDay,
  weekday,
  when,
} from "#/lib/format";

const AFTERNOON = "2026-10-29T13:35:02Z";
const MORNING = "2026-03-02T09:05:00Z";

function onClock(timeZone: string | undefined, hour12: boolean) {
  setClockSource(() => ({ timeZone, hour12 }));
}

afterEach(() => onClock("UTC", true));

describe("absolute times on the reader's clock", () => {
  test("a 12-hour clock in UTC", () => {
    onClock("UTC", true);
    expect(when(AFTERNOON)).toBe("Oct 29, 2026, 1:35 PM");
    expect(day(AFTERNOON)).toBe("Oct 29, 2026");
    expect(stamp(AFTERNOON)).toBe("Oct 29, 1:35 PM");
    expect(exact(AFTERNOON)).toBe("Oct 29, 2026, 1:35:02 PM UTC");
    expect(clock(MORNING)).toBe("9:05 AM");
    expect(shortDay(AFTERNOON)).toBe("Oct 29");
  });

  test("a 24-hour clock pads the hour", () => {
    onClock("UTC", false);
    expect(when(AFTERNOON)).toBe("Oct 29, 2026, 13:35");
    expect(clock(MORNING)).toBe("09:05");
    expect(exact(MORNING)).toBe("Mar 2, 2026, 09:05:00 UTC");
  });

  test("midnight and noon on a 12-hour clock", () => {
    onClock("UTC", true);
    expect(clock("2026-10-29T00:10:00Z")).toBe("12:10 AM");
    expect(clock("2026-10-29T12:00:00Z")).toBe("12:00 PM");
  });

  test("the reader's zone moves the day as well as the hour", () => {
    onClock("Pacific/Auckland", false);
    expect(when("2026-10-29T13:35:02Z")).toBe("Oct 30, 2026, 02:35");
    onClock("America/Los_Angeles", true);
    expect(stamp("2026-03-08T09:30:00Z")).toBe("Mar 8, 1:30 AM");
    expect(stamp("2026-03-08T10:30:00Z")).toBe("Mar 8, 3:30 AM");
  });

  test("a status page's zone wins over the reader's and is named", () => {
    onClock("UTC", false);
    expect(when(AFTERNOON, "America/New_York")).toBe("Oct 29, 2026, 09:35 EDT");
    expect(inZone(AFTERNOON, "Asia/Tokyo")).toBe("Oct 29, 2026, 22:35");
  });

  test("a zone the runtime does not know reads in the runtime's own, never throwing", () => {
    onClock(undefined, true);
    const own = when(AFTERNOON);
    onClock("not/a-zone", true);
    expect(when(AFTERNOON)).toBe(own);
    onClock("", true);
    expect(when(AFTERNOON)).toBe(own);
    expect(when(AFTERNOON, "not/a-zone")).toBe(`${own} ${exact(AFTERNOON).split(" ").at(-1)}`);
  });

  test("nothing to show reads as a dash", () => {
    expect(when(null)).toBe("—");
    expect(when(undefined)).toBe("—");
  });

  test("a shift names its weekday, in the schedule's zone when it has one", () => {
    onClock("UTC", true);
    expect(shiftTime("2026-11-02T18:00:00Z")).toBe("Mon, Nov 2, 6:00 PM");
    expect(shiftTime("2026-11-02T23:30:00Z", "Asia/Tokyo")).toBe("Tue, Nov 3, 8:30 AM");
  });
});

describe("chart axes", () => {
  test("ticks within a day follow the hour cycle", () => {
    onClock("UTC", true);
    expect(tick("2026-10-29T13:00:00Z", false)).toBe("1 PM");
    expect(tick("2026-10-29T13:30:00Z", false)).toBe("1:30 PM");
    onClock("UTC", false);
    expect(tick("2026-10-29T13:00:00Z", false)).toBe("13:00");
  });

  test("daily ticks name the day", () => {
    onClock("UTC", true);
    expect(tick(AFTERNOON, true)).toBe("Oct 29");
  });
});

describe("dates that are not instants", () => {
  test("a calendar day is never moved by a zone", () => {
    onClock("Pacific/Auckland", true);
    expect(calendarDay("2026-01-01")).toBe("Jan 1");
    expect(calendarDay("2026-12-31", { year: true })).toBe("Dec 31, 2026");
  });

  test("a month by its key or by an instant in a zone", () => {
    expect(month("2026-10")).toBe("October 2026");
    expect(month("2026-10-31T23:30:00Z", "Europe/Berlin")).toBe("November 2026");
    expect(month("2026-10-31T23:30:00Z", "UTC")).toBe("October 2026");
  });

  test("a wall clock's weekday and time of day", () => {
    expect(weekday("2026-11-02T02:00")).toBe("Monday");
    onClock("UTC", true);
    expect(timeOfDay("02:00")).toBe("2:00 AM");
    expect(timeOfDay("14:30")).toBe("2:30 PM");
    onClock("UTC", false);
    expect(timeOfDay("02:00")).toBe("02:00");
  });
});

describe("relative times", () => {
  const now = Date.parse("2026-10-29T12:00:00Z");
  test("past and future in the largest whole unit", () => {
    expect(ago("2026-10-29T11:57:00Z", now)).toBe("3 minutes ago");
    expect(ago("2026-10-29T14:00:00Z", now)).toBe("in 2 hours");
    expect(ago("2026-10-29T12:00:00Z", now)).toBe("now");
    expect(ago(null, now)).toBe("never");
  });
});

describe("durations", () => {
  test("measured spans keep their milliseconds", () => {
    expect(ms(null)).toBe("—");
    expect(ms(850.4)).toBe("850 ms");
    expect(ms(1234)).toBe("1.23 s");
    expect(ms(12_345)).toBe("12.3 s");
    expect(ms(125_000)).toBe("2 min 5 s");
    expect(ms(120_000)).toBe("2 min");
    expect(ms(13_200_000)).toBe("3 h 40 min");
    expect(ms(187_200_000)).toBe("2 d 4 h");
  });

  test("wall-clock spans floor to the whole second", () => {
    expect(seconds(999)).toBe("0 s");
    expect(seconds(42_900)).toBe("42 s");
    expect(seconds(125_999)).toBe("2 min 5 s");
    expect(seconds(-5)).toBe("0 s");
  });

  test("an elapsed time never shows milliseconds", () => {
    const from = "2026-10-29T12:00:00.000Z";
    expect(duration(from, null, Date.parse("2026-10-29T12:00:00.069Z"))).toBe("just now");
    expect(duration(from, "2026-10-29T12:00:00.101Z")).toBe("under 1 s");
    expect(duration(from, null, Date.parse("2026-10-29T12:00:12.900Z"))).toBe("12 s");
    expect(duration(from, "2026-10-29T13:02:03Z")).toBe("1 h 2 min");
  });

  test("a playhead keeps the unit of the length it plays", () => {
    expect(playhead(1.5, 3.08)).toBe("1.50 s");
    expect(playhead(45.7, 125)).toBe("45 s");
    expect(playhead(75, 125)).toBe("1 min 15 s");
  });
});

describe("numbers", () => {
  test("percent truncates, so 99.996 never reads 100", () => {
    expect(percent(null)).toBe("—");
    expect(percent(100)).toBe("100%");
    expect(percent(99.996)).toBe("99.99%");
    expect(percent(99.29)).toBe("99.29%");
    expect(percent(42.37)).toBe("42.3%");
  });

  test("a share of pixels", () => {
    expect(share(null)).toBe("");
    expect(share(0)).toBe("0%");
    expect(share(0.00001)).toBe("under 0.01%");
    expect(share(0.0124)).toBe("1.24%");
  });

  test("counts and intervals", () => {
    expect(count(1234567)).toBe("1,234,567");
    expect(interval(86_400)).toBe("daily");
    expect(interval(172_800)).toBe("every 2 days");
    expect(interval(3600)).toBe("hourly");
    expect(interval(7200)).toBe("every 2 hours");
    expect(interval(60)).toBe("every minute");
    expect(interval(300)).toBe("every 5 minutes");
    expect(interval(45)).toBe("every 45 seconds");
  });
});
