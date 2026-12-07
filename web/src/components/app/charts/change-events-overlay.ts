import type { Schemas } from "#/api/client";

export type ChartWindow = "24h" | "7d" | "30d" | "90d";
export type ChangeEventKind = Schemas["ChangeEventKind"];
export type ChangeEventLike = Pick<
  Schemas["ChangeEvent"],
  "id" | "kind" | "title" | "version" | "environment" | "commitSha" | "url" | "occurredAt"
>;

export type ChangeEventMarker<T extends ChangeEventLike = ChangeEventLike> = {
  /** Series bucket ISO timestamp this marker aligns to on a categorical X axis. */
  at: string;
  events: T[];
  primaryKind: ChangeEventKind;
};

export type BucketedChangeEvents<T extends ChangeEventLike = ChangeEventLike> = {
  byBucket: Map<string, T[]>;
  markers: ChangeEventMarker<T>[];
  inWindow: T[];
};

export type NearbyRelation = "before" | "at" | "after";

export type NearbyChangeEvent<T extends ChangeEventLike = ChangeEventLike> = {
  event: T;
  deltaMs: number;
  relation: NearbyRelation;
  relativeLabel: string;
};

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;

export const INCIDENT_CHANGE_WINDOW_BEFORE_MS = 2 * HOUR_MS;
export const INCIDENT_CHANGE_WINDOW_AFTER_MS = 2 * HOUR_MS;

/** Visual styling tokens for each change event kind across charts and strips. */
export const CHANGE_EVENT_KIND_STYLE: Record<
  ChangeEventKind,
  { label: string; stroke: string; badgeClass: string; dotClass: string }
> = {
  deploy: {
    label: "Deploy",
    stroke: "var(--info)",
    badgeClass: "border-info/30 bg-info-subtle text-info-foreground",
    dotClass: "bg-info",
  },
  config: {
    label: "Config",
    stroke: "var(--warn)",
    badgeClass: "border-warn/30 bg-warn-subtle text-warn-foreground",
    dotClass: "bg-warn",
  },
  feature_flag: {
    label: "Feature flag",
    stroke: "var(--ok)",
    badgeClass: "border-ok/30 bg-ok-subtle text-ok-foreground",
    dotClass: "bg-ok",
  },
  incident: {
    label: "Incident",
    stroke: "var(--bad)",
    badgeClass: "border-bad/30 bg-bad-subtle text-bad-foreground",
    dotClass: "bg-bad",
  },
  other: {
    label: "Other",
    stroke: "var(--neutral)",
    badgeClass: "border-border bg-sunken text-muted-foreground",
    dotClass: "bg-neutral",
  },
};

const KIND_PRIORITY: Record<ChangeEventKind, number> = {
  incident: 0,
  deploy: 1,
  config: 2,
  feature_flag: 3,
  other: 4,
};

export function windowRangeMs(window: ChartWindow): number {
  switch (window) {
    case "24h":
      return DAY_MS;
    case "7d":
      return 7 * DAY_MS;
    case "30d":
      return 30 * DAY_MS;
    case "90d":
      return 90 * DAY_MS;
  }
}

/**
 * Derives deterministic UTC `[since, until]` query bounds from a chart's
 * series timestamps, matching `bucketChangeEvents`'s `[minMs, maxMs]` window
 * (`[first - step / 2, last + step]`). Returns `null` when the series has no
 * valid timestamps so callers can skip fetching unused change events.
 */
export function changeEventWindowBounds(
  series: readonly { at: string }[],
): { sinceIso: string; untilIso: string; startMs: number; endMs: number } | null {
  const parsed = series.map((point) => Date.parse(point.at)).filter((ms) => Number.isFinite(ms));
  if (parsed.length === 0) return null;
  const first = Math.min(...parsed);
  const last = Math.max(...parsed);
  const step = inferBucketStepMs(parsed);
  const startMs = first - step / 2;
  const endMs = last + step;
  return {
    sinceIso: new Date(startMs).toISOString(),
    untilIso: new Date(endMs).toISOString(),
    startMs,
    endMs,
  };
}

function inferBucketStepMs(timestamps: number[]): number {
  if (timestamps.length < 2) return HOUR_MS;
  const sorted = [...timestamps].sort((a, b) => a - b);
  let minStep = Number.POSITIVE_INFINITY;
  for (let i = 1; i < sorted.length; i++) {
    const diff = sorted[i]! - sorted[i - 1]!;
    if (diff > 0 && diff < minStep) minStep = diff;
  }
  return Number.isFinite(minStep) ? minStep : HOUR_MS;
}

function pickPrimaryKind(events: readonly ChangeEventLike[]): ChangeEventKind {
  let best: ChangeEventKind = "other";
  let bestRank = KIND_PRIORITY.other;
  for (const event of events) {
    const rank = KIND_PRIORITY[event.kind] ?? KIND_PRIORITY.other;
    if (rank < bestRank) {
      bestRank = rank;
      best = event.kind;
    }
  }
  return best;
}

/**
 * Snaps change events that fall inside a chart's time span to the nearest
 * categorical X-axis bucket `at`. Events outside the series time span (with
 * half-bucket edge slack) are omitted.
 */
export function bucketChangeEvents<T extends ChangeEventLike>(
  series: readonly { at: string }[],
  events: readonly T[],
): BucketedChangeEvents<T> {
  const byBucket = new Map<string, T[]>();
  if (series.length === 0 || events.length === 0) {
    return { byBucket, markers: [], inWindow: [] };
  }

  const buckets = series
    .map((point) => ({ at: point.at, ms: Date.parse(point.at) }))
    .filter((entry) => Number.isFinite(entry.ms))
    .sort((a, b) => a.ms - b.ms);

  if (buckets.length === 0) {
    return { byBucket, markers: [], inWindow: [] };
  }

  const step = inferBucketStepMs(buckets.map((b) => b.ms));
  const minMs = buckets[0]!.ms - step / 2;
  const maxMs = buckets[buckets.length - 1]!.ms + step;
  const inWindow: T[] = [];

  for (const event of events) {
    const ms = Date.parse(event.occurredAt);
    if (!Number.isFinite(ms) || ms < minMs || ms > maxMs) continue;
    let nearest = buckets[0]!;
    let bestDist = Math.abs(ms - nearest.ms);
    for (let i = 1; i < buckets.length; i++) {
      const candidate = buckets[i]!;
      const dist = Math.abs(ms - candidate.ms);
      if (dist < bestDist) {
        bestDist = dist;
        nearest = candidate;
      }
    }
    inWindow.push(event);
    const list = byBucket.get(nearest.at);
    if (list) list.push(event);
    else byBucket.set(nearest.at, [event]);
  }

  // Keep events inside each bucket sorted newest-first for consistent tooltips.
  for (const list of byBucket.values()) {
    list.sort((a, b) => Date.parse(b.occurredAt) - Date.parse(a.occurredAt));
  }
  inWindow.sort((a, b) => Date.parse(b.occurredAt) - Date.parse(a.occurredAt));

  const markers: ChangeEventMarker<T>[] = [];
  for (const bucket of buckets) {
    const matched = byBucket.get(bucket.at);
    if (matched && matched.length > 0) {
      markers.push({
        at: bucket.at,
        events: matched,
        primaryKind: pickPrimaryKind(matched),
      });
    }
  }

  return { byBucket, markers, inWindow };
}

/** Computes `[since, until]` bounds around an incident's `openedAt` timestamp. */
export function incidentChangeBounds(
  openedAtIso: string,
  options?: { beforeMs?: number; afterMs?: number },
): { sinceIso: string; untilIso: string; startMs: number; endMs: number } | null {
  const openedMs = Date.parse(openedAtIso);
  if (!Number.isFinite(openedMs)) return null;
  const beforeMs = options?.beforeMs ?? INCIDENT_CHANGE_WINDOW_BEFORE_MS;
  const afterMs = options?.afterMs ?? INCIDENT_CHANGE_WINDOW_AFTER_MS;
  const startMs = openedMs - beforeMs;
  const endMs = openedMs + afterMs;
  return {
    sinceIso: new Date(startMs).toISOString(),
    untilIso: new Date(endMs).toISOString(),
    startMs,
    endMs,
  };
}

/** Formats how far before or after an incident opened a change event occurred. */
export function formatRelativeToIncident(eventIso: string, openedAtIso: string): string {
  const eventMs = Date.parse(eventIso);
  const openedMs = Date.parse(openedAtIso);
  if (!Number.isFinite(eventMs) || !Number.isFinite(openedMs)) return "";
  const deltaMs = eventMs - openedMs;
  const absSeconds = Math.abs(deltaMs) / 1000;
  if (absSeconds < 60) return "At incident start";

  const totalMinutes = Math.round(absSeconds / 60);
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  const span = hours > 0 ? (minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`) : `${totalMinutes}m`;
  return deltaMs < 0 ? `${span} before` : `${span} after`;
}

/**
 * Selects up to `maxItems` change events within `[openedAt - beforeMs, openedAt + afterMs]`,
 * prioritizing events closest in time to `openedAt` (breaking ties in favor of
 * events before or at incident start) before sorting the retained slice newest-first.
 */
export function nearbyChangeEvents<T extends ChangeEventLike>(
  events: readonly T[],
  openedAtIso: string,
  options?: { beforeMs?: number; afterMs?: number; maxItems?: number },
): NearbyChangeEvent<T>[] {
  const bounds = incidentChangeBounds(openedAtIso, options);
  if (!bounds) return [];
  const openedMs = Date.parse(openedAtIso);
  const maxItems = options?.maxItems ?? 8;

  const matched: NearbyChangeEvent<T>[] = [];
  for (const event of events) {
    const ms = Date.parse(event.occurredAt);
    if (!Number.isFinite(ms) || ms < bounds.startMs || ms > bounds.endMs) continue;
    const deltaMs = ms - openedMs;
    const relation: NearbyRelation = Math.abs(deltaMs) < 60_000 ? "at" : deltaMs < 0 ? "before" : "after";
    matched.push({
      event,
      deltaMs,
      relation,
      relativeLabel: formatRelativeToIncident(event.occurredAt, openedAtIso),
    });
  }

  matched.sort((a, b) => {
    const distDiff = Math.abs(a.deltaMs) - Math.abs(b.deltaMs);
    if (distDiff !== 0) return distDiff;
    const aPriority = a.relation === "after" ? 1 : 0;
    const bPriority = b.relation === "after" ? 1 : 0;
    if (aPriority !== bPriority) return aPriority - bPriority;
    return Date.parse(b.event.occurredAt) - Date.parse(a.event.occurredAt);
  });

  return matched.slice(0, maxItems).sort((a, b) => Date.parse(b.event.occurredAt) - Date.parse(a.event.occurredAt));
}
