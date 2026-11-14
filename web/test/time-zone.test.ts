import { describe, expect, test } from "bun:test";
import { fromZonedInput, localTimeZone, supportedTimeZone, timeZones, toZonedInput } from "#/lib/time-zone";

describe("datetime-local values in a named zone", () => {
  test("an instant reads as that zone's wall clock", () => {
    expect(toZonedInput("2026-10-29T13:35:00Z", "UTC")).toBe("2026-10-29T13:35");
    expect(toZonedInput("2026-10-29T13:35:00Z", "Europe/Berlin")).toBe("2026-10-29T14:35");
    expect(toZonedInput(new Date("2026-07-01T23:30:00Z"), "Asia/Tokyo")).toBe("2026-07-02T08:30");
  });

  test("a wall clock reads back as the instant it names", () => {
    expect(fromZonedInput("2026-10-29T14:35", "Europe/Berlin")).toBe("2026-10-29T13:35:00.000Z");
    expect(fromZonedInput("2026-07-01T14:35", "Europe/Berlin")).toBe("2026-07-01T12:35:00.000Z");
    expect(fromZonedInput("2026-01-15T09:00", "UTC")).toBe("2026-01-15T09:00:00.000Z");
  });

  test("the offset is taken at the answer, across a daylight saving change", () => {
    // Berlin moves from +1 to +2 at 02:00 on Mar 29, 2026.
    expect(fromZonedInput("2026-03-29T01:30", "Europe/Berlin")).toBe("2026-03-29T00:30:00.000Z");
    expect(fromZonedInput("2026-03-29T03:30", "Europe/Berlin")).toBe("2026-03-29T01:30:00.000Z");
    // And back from +2 to +1 at 03:00 on Oct 25, 2026.
    expect(fromZonedInput("2026-10-25T04:00", "Europe/Berlin")).toBe("2026-10-25T03:00:00.000Z");
  });

  test("a round trip keeps the minute", () => {
    for (const zone of ["UTC", "America/New_York", "Asia/Kolkata", "Australia/Adelaide"]) {
      const instant = "2026-05-17T06:45:00.000Z";
      expect(fromZonedInput(toZonedInput(instant, zone), zone)).toBe(instant);
    }
  });
});

describe("a zone from outside", () => {
  test("a garbage value is refused", () => {
    expect(supportedTimeZone("not/a-zone")).toBeUndefined();
    expect(supportedTimeZone("Europe/Berlin; drop")).toBeUndefined();
  });

  test("an empty value is no zone", () => {
    expect(supportedTimeZone("")).toBeUndefined();
    expect(supportedTimeZone(undefined)).toBeUndefined();
    expect(supportedTimeZone(null)).toBeUndefined();
  });

  test("a supported zone is kept, UTC among them", () => {
    expect(supportedTimeZone("Europe/Berlin")).toBe("Europe/Berlin");
    expect(supportedTimeZone("UTC")).toBe("UTC");
  });
});

describe("the zones offered", () => {
  test("UTC is always among them", () => {
    expect(timeZones()).toContain("UTC");
    expect(timeZones()).toContain("Europe/Berlin");
  });

  test("the runtime's own zone, else UTC", () => {
    expect(localTimeZone()).toBe(Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC");
  });
});
