import { describe, expect, test } from "bun:test";
import {
  CHANGE_EVENT_KIND_STYLE,
  INCIDENT_CHANGE_WINDOW_AFTER_MS,
  INCIDENT_CHANGE_WINDOW_BEFORE_MS,
  bucketChangeEvents,
  changeEventWindowBounds,
  formatRelativeToIncident,
  incidentChangeBounds,
  nearbyChangeEvents,
  windowRangeMs,
} from "#/components/app/charts/change-events-overlay";
import type { ChangeEventLike } from "#/components/app/charts/change-events-overlay";
import { safeExternalHref } from "#/lib/slo";

function makeEvent(overrides: Partial<ChangeEventLike> & { id: string; occurredAt: string }): ChangeEventLike {
  return {
    kind: "deploy",
    title: "Deploy api",
    version: "v2.4.0",
    environment: "production",
    commitSha: "a1b2c3d4",
    url: "https://github.com/acme/api/releases/tag/v2.4.0",
    ...overrides,
  };
}

describe("change event chart window and bucketing helpers", () => {
  test("windowRangeMs matches 24h, 7d, 30d, and 90d durations", () => {
    expect(windowRangeMs("24h")).toBe(24 * 60 * 60 * 1000);
    expect(windowRangeMs("7d")).toBe(7 * 24 * 60 * 60 * 1000);
    expect(windowRangeMs("30d")).toBe(30 * 24 * 60 * 60 * 1000);
    expect(windowRangeMs("90d")).toBe(90 * 24 * 60 * 60 * 1000);
  });

  test("changeEventWindowBounds returns null for empty series and deterministic bounds from series", () => {
    expect(changeEventWindowBounds([])).toBeNull();
    expect(changeEventWindowBounds([{ at: "not-a-timestamp" }])).toBeNull();

    const series = [{ at: "2026-12-07T10:00:00Z" }, { at: "2026-12-07T11:00:00Z" }, { at: "2026-12-07T12:00:00Z" }];
    const firstCall = changeEventWindowBounds(series);
    const secondCall = changeEventWindowBounds(series);
    expect(firstCall).not.toBeNull();
    // Deterministic across calls (no Date.now()) and matches bucketChangeEvents's [first - step/2, last + step] window.
    expect(firstCall).toEqual(secondCall);
    expect(firstCall!.sinceIso).toBe("2026-12-07T09:30:00.000Z");
    expect(firstCall!.untilIso).toBe("2026-12-07T13:00:00.000Z");
  });

  test("bucketChangeEvents snaps in-window events to nearest bucket and excludes out-of-window events", () => {
    const series = [{ at: "2026-12-07T10:00:00Z" }, { at: "2026-12-07T11:00:00Z" }, { at: "2026-12-07T12:00:00Z" }];
    const events: ChangeEventLike[] = [
      makeEvent({ id: "old", occurredAt: "2026-12-07T08:00:00Z", title: "Too old" }),
      makeEvent({ id: "cfg", kind: "config", occurredAt: "2026-12-07T10:42:00Z", title: "Config tweak" }),
      makeEvent({ id: "inc", kind: "incident", occurredAt: "2026-12-07T11:10:00Z", title: "Upstream outage" }),
      makeEvent({ id: "flag", kind: "feature_flag", occurredAt: "2026-12-07T12:20:00Z", title: "Enable checkout v2" }),
      makeEvent({ id: "future", occurredAt: "2026-12-07T15:00:00Z", title: "Way later" }),
    ];

    const result = bucketChangeEvents(series, events);
    expect(result.inWindow.map((e) => e.id)).toEqual(["flag", "inc", "cfg"]);
    expect(result.markers).toHaveLength(2);

    // Both `cfg` (10:42) and `inc` (11:10) snap to 11:00; `incident` wins primaryKind priority
    expect(result.markers[0]?.at).toBe("2026-12-07T11:00:00Z");
    expect(result.markers[0]?.primaryKind).toBe("incident");
    expect(result.markers[0]?.events.map((e) => e.id)).toEqual(["inc", "cfg"]);

    expect(result.markers[1]?.at).toBe("2026-12-07T12:00:00Z");
    expect(result.markers[1]?.primaryKind).toBe("feature_flag");
    expect(result.byBucket.get("2026-12-07T10:00:00Z")).toBeUndefined();
  });

  test("every ChangeEventKind has distinct stroke and badge styling", () => {
    for (const kind of ["deploy", "config", "feature_flag", "incident", "other"] as const) {
      expect(CHANGE_EVENT_KIND_STYLE[kind].label.length).toBeGreaterThan(0);
      expect(CHANGE_EVENT_KIND_STYLE[kind].stroke).toStartWith("var(--");
      expect(CHANGE_EVENT_KIND_STYLE[kind].badgeClass.length).toBeGreaterThan(0);
    }
  });
});

describe("incident nearby change events correlation", () => {
  const openedAt = "2026-12-07T14:00:00Z";

  test("incidentChangeBounds defaults to ±2h around incident openedAt", () => {
    const bounds = incidentChangeBounds(openedAt);
    expect(bounds).not.toBeNull();
    expect(bounds!.sinceIso).toBe("2026-12-07T12:00:00.000Z");
    expect(bounds!.untilIso).toBe("2026-12-07T16:00:00.000Z");
    expect(bounds!.endMs - bounds!.startMs).toBe(INCIDENT_CHANGE_WINDOW_BEFORE_MS + INCIDENT_CHANGE_WINDOW_AFTER_MS);
    expect(incidentChangeBounds("not-a-timestamp")).toBeNull();
  });

  test("formatRelativeToIncident describes before, at, and after timings clearly", () => {
    expect(formatRelativeToIncident("2026-12-07T13:59:30Z", openedAt)).toBe("At incident start");
    expect(formatRelativeToIncident("2026-12-07T13:46:00Z", openedAt)).toBe("14m before");
    expect(formatRelativeToIncident("2026-12-07T12:40:00Z", openedAt)).toBe("1h 20m before");
    expect(formatRelativeToIncident("2026-12-07T12:00:00Z", openedAt)).toBe("2h before");
    expect(formatRelativeToIncident("2026-12-07T14:08:00Z", openedAt)).toBe("8m after");
    expect(formatRelativeToIncident("2026-12-07T15:30:00Z", openedAt)).toBe("1h 30m after");
  });

  test("nearbyChangeEvents filters to ±2h, prioritizes closest events before slicing, and sorts retained newest-first", () => {
    const events: ChangeEventLike[] = [
      makeEvent({ id: "too-early", occurredAt: "2026-12-07T11:59:00Z" }),
      makeEvent({ id: "before-1h", occurredAt: "2026-12-07T13:00:00Z", kind: "config" }),
      makeEvent({ id: "before-12m", occurredAt: "2026-12-07T13:48:00Z", kind: "deploy" }),
      makeEvent({ id: "at-start", occurredAt: "2026-12-07T14:00:20Z", kind: "feature_flag" }),
      makeEvent({ id: "after-15m", occurredAt: "2026-12-07T14:15:00Z", kind: "deploy" }),
      makeEvent({ id: "too-late", occurredAt: "2026-12-07T16:01:00Z" }),
    ];

    const matched = nearbyChangeEvents(events, openedAt);
    expect(matched.map((item) => item.event.id)).toEqual(["after-15m", "at-start", "before-12m", "before-1h"]);
    expect(matched.map((item) => item.relation)).toEqual(["after", "at", "before", "before"]);
    expect(matched[2]?.relativeLabel).toBe("12m before");

    // Closest two events to 14:00:00 are `at-start` (+20s) and `before-12m` (-12m), displayed newest-first.
    const capped = nearbyChangeEvents(events, openedAt, { maxItems: 2 });
    expect(capped).toHaveLength(2);
    expect(capped.map((item) => item.event.id)).toEqual(["at-start", "before-12m"]);
  });

  test("nearbyChangeEvents retains a pre-incident deploy even when 6+ post-incident events occur", () => {
    const events: ChangeEventLike[] = [
      makeEvent({
        id: "root-cause-deploy",
        occurredAt: "2026-12-07T13:55:00Z",
        kind: "deploy",
        title: "Deploy v2.5.0",
      }),
      makeEvent({ id: "post-1", occurredAt: "2026-12-07T14:10:00Z", kind: "config", title: "Disable cache" }),
      makeEvent({ id: "post-2", occurredAt: "2026-12-07T14:20:00Z", kind: "feature_flag", title: "Kill switch" }),
      makeEvent({ id: "post-3", occurredAt: "2026-12-07T14:30:00Z", kind: "deploy", title: "Rollback attempt 1" }),
      makeEvent({ id: "post-4", occurredAt: "2026-12-07T14:40:00Z", kind: "config", title: "Scale replicas" }),
      makeEvent({ id: "post-5", occurredAt: "2026-12-07T14:50:00Z", kind: "deploy", title: "Rollback attempt 2" }),
      makeEvent({ id: "post-6", occurredAt: "2026-12-07T15:00:00Z", kind: "config", title: "Restore limits" }),
      makeEvent({ id: "post-7", occurredAt: "2026-12-07T15:10:00Z", kind: "feature_flag", title: "Re-enable flag" }),
    ];

    const matched = nearbyChangeEvents(events, openedAt, { maxItems: 6 });
    expect(matched).toHaveLength(6);
    expect(matched.map((item) => item.event.id)).toEqual([
      "post-5",
      "post-4",
      "post-3",
      "post-2",
      "post-1",
      "root-cause-deploy",
    ]);

    // Equidistant tie breaks in favor of `before` over `after`.
    const tie = nearbyChangeEvents(
      [
        makeEvent({ id: "before-10m", occurredAt: "2026-12-07T13:50:00Z" }),
        makeEvent({ id: "after-10m", occurredAt: "2026-12-07T14:10:00Z" }),
      ],
      openedAt,
      { maxItems: 1 },
    );
    expect(tie.map((item) => item.event.id)).toEqual(["before-10m"]);
  });

  test("external links are sanitized with safeExternalHref", () => {
    expect(safeExternalHref("https://github.com/acme/repo/pull/42")).toBe("https://github.com/acme/repo/pull/42");
    expect(safeExternalHref("javascript:alert(1)")).toBeNull();
    expect(safeExternalHref("data:text/html,boom")).toBeNull();
  });
});
