import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  ArrowRight,
  CircleAlert,
  ExternalLink,
  Flag,
  GitCommitHorizontal,
  Rocket,
  SlidersHorizontal,
  Tag,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { useId, useMemo } from "react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import {
  CHANGE_EVENT_KIND_STYLE,
  incidentChangeBounds,
  nearbyChangeEvents,
} from "#/components/app/charts/change-events-overlay";
import type { ChangeEventKind } from "#/components/app/charts/change-events-overlay";
import { Panel } from "#/components/app/page";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { safeExternalHref } from "#/lib/slo";

type ChangeEvent = Schemas["ChangeEvent"];

const KIND_ICON: Record<ChangeEventKind, LucideIcon> = {
  deploy: Rocket,
  config: SlidersHorizontal,
  feature_flag: Flag,
  incident: CircleAlert,
  other: Tag,
};

/**
 * Fetches project change events within a UTC `[sinceIso, untilIso]` time range
 * via the generated OpenAPI client.
 */
export function useWindowChangeEvents({
  org,
  project,
  sinceIso,
  untilIso,
  limit = 100,
  enabled = true,
}: {
  org: string;
  project: string;
  sinceIso?: string;
  untilIso?: string;
  limit?: number;
  enabled?: boolean;
}) {
  return useQuery({
    queryKey: [...keys.org(org), "projects", project, "change-events", "window", sinceIso ?? "", untilIso ?? "", limit],
    queryFn: async () => {
      const page = await unwrap(
        api.GET("/api/v1/orgs/{org}/projects/{project}/change-events", {
          params: {
            path: { org, project },
            query: {
              ...(sinceIso ? { since: sinceIso } : {}),
              ...(untilIso ? { until: untilIso } : {}),
              limit,
            },
          },
        }),
      );
      return page.items;
    },
    enabled: enabled && Boolean(sinceIso && untilIso),
    staleTime: 60_000,
  });
}

function ChangeEventKindPill({ kind, compact = false }: { kind: ChangeEventKind; compact?: boolean }) {
  const style = CHANGE_EVENT_KIND_STYLE[kind] ?? CHANGE_EVENT_KIND_STYLE.other;
  const Icon = KIND_ICON[kind] ?? KIND_ICON.other;
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-full border font-medium whitespace-nowrap",
        compact ? "px-1.5 py-0 text-[11px] leading-4" : "px-2 py-0.5 type-meta",
        style.badgeClass,
      )}
    >
      <Icon className="size-3 shrink-0" aria-hidden />
      {style.label}
    </span>
  );
}

/** Rich details for one change event, used in hover cards and popovers. */
export function ChangeEventDetailCard({ event, relativeLabel }: { event: ChangeEvent; relativeLabel?: string }) {
  const href = safeExternalHref(event.url);
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <ChangeEventKindPill kind={event.kind} />
        {event.environment && (
          <Badge variant="outline" className="font-normal text-muted-foreground">
            {event.environment}
          </Badge>
        )}
      </div>

      <p className="font-medium text-foreground">{event.title}</p>

      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 type-meta text-muted-foreground">
        {event.version && <span className="font-mono text-foreground">{event.version}</span>}
        {event.commitSha && (
          <span className="inline-flex items-center gap-1 font-mono">
            <GitCommitHorizontal className="size-3 shrink-0 text-faint" aria-hidden />
            {event.commitSha.slice(0, 7)}
          </span>
        )}
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-2 type-meta text-faint">
        <span className="tabular-nums">
          <Timestamp iso={event.occurredAt} absolute />
          {relativeLabel ? ` · ${relativeLabel}` : ""}
        </span>
        {href && (
          <a
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1 font-medium text-link hover:underline"
          >
            Open link
            <ExternalLink className="size-3" aria-hidden />
          </a>
        )}
      </div>
    </div>
  );
}

const MAX_STRIP_MARKERS = 6;

/**
 * Interactive change-event marker bar shown beneath a chart when change events
 * overlap its active window. Each marker opens a keyboard/click/touch popover.
 */
export function ChangeEventMarkerStrip({ events, className }: { events: ChangeEvent[]; className?: string }) {
  if (events.length === 0) return null;
  const visible = events.slice(0, MAX_STRIP_MARKERS);
  const overflow = events.length - visible.length;

  return (
    <div
      className={cn("mt-1.5 flex flex-wrap items-center gap-1.5 border-t px-2 pt-2 pb-1", className)}
      aria-label="Change events in time range"
    >
      <span className="mr-0.5 type-meta text-faint">Changes</span>
      {visible.map((event) => {
        const style = CHANGE_EVENT_KIND_STYLE[event.kind] ?? CHANGE_EVENT_KIND_STYLE.other;
        const Icon = KIND_ICON[event.kind] ?? KIND_ICON.other;
        return (
          <Popover key={event.id}>
            <PopoverTrigger asChild>
              <button
                type="button"
                className={cn(
                  "inline-flex max-w-52 items-center gap-1.5 rounded-full border px-2 py-0.5 type-meta transition-opacity hover:opacity-90 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                  style.badgeClass,
                )}
              >
                <Icon className="size-3 shrink-0" aria-hidden />
                <span className="truncate font-medium">{event.title}</span>
                {event.version && <span className="shrink-0 font-mono opacity-80">{event.version}</span>}
              </button>
            </PopoverTrigger>
            <PopoverContent align="start" className="w-80 p-3">
              <ChangeEventDetailCard event={event} />
            </PopoverContent>
          </Popover>
        );
      })}
      {overflow > 0 && (
        <Popover>
          <PopoverTrigger asChild>
            <button
              type="button"
              className="rounded-full border border-border bg-sunken px-2 py-0.5 type-meta text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            >
              +{overflow} more
            </button>
          </PopoverTrigger>
          <PopoverContent align="start" className="max-h-80 w-80 overflow-y-auto p-3">
            <div className="flex flex-col divide-y">
              {events.slice(MAX_STRIP_MARKERS).map((event) => (
                <div key={event.id} className="py-2.5 first:pt-0 last:pb-0">
                  <ChangeEventDetailCard event={event} />
                </div>
              ))}
            </div>
          </PopoverContent>
        </Popover>
      )}
    </div>
  );
}

/**
 * Compact "Recent changes" correlation strip for the incident detail view,
 * surfacing project change events recorded within ±2h of when the incident opened.
 */
export function IncidentChangeEventsStrip({
  org,
  project,
  openedAt,
}: {
  org: string;
  project: string;
  openedAt: string;
}) {
  const headingId = useId();
  const bounds = useMemo(() => incidentChangeBounds(openedAt), [openedAt]);
  const query = useWindowChangeEvents({
    org,
    project,
    sinceIso: bounds?.sinceIso,
    untilIso: bounds?.untilIso,
    limit: 25,
    enabled: Boolean(bounds),
  });

  const nearby = useMemo(
    () => (query.data ? nearbyChangeEvents(query.data, openedAt, { maxItems: 6 }) : []),
    [query.data, openedAt],
  );

  if (nearby.length === 0) return null;

  return (
    <section aria-labelledby={headingId} className="mb-8">
      <Panel className="p-4">
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <GitCommitHorizontal className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            <h2 id={headingId} className="type-subheading">
              Recent changes
            </h2>
            <span className="type-meta text-faint">Within 2h of incident start</span>
          </div>
          <Link
            to="/$org/$project/change-events"
            params={{ org, project }}
            className="inline-flex items-center gap-1 type-meta font-medium text-link hover:underline"
          >
            All change events
            <ArrowRight className="size-3.5" aria-hidden />
          </Link>
        </div>

        <ul className="divide-y">
          {nearby.map(({ event, relation, relativeLabel }) => {
            const href = safeExternalHref(event.url);
            return (
              <li
                key={event.id}
                className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5 py-2 first:pt-0 last:pb-0"
              >
                <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
                  <ChangeEventKindPill kind={event.kind} compact />
                  <Popover>
                    <PopoverTrigger asChild>
                      <button
                        type="button"
                        className="min-w-0 truncate text-left font-medium text-foreground underline-offset-4 hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                      >
                        {event.title}
                      </button>
                    </PopoverTrigger>
                    <PopoverContent align="start" className="w-80 p-3">
                      <ChangeEventDetailCard event={event} relativeLabel={relativeLabel} />
                    </PopoverContent>
                  </Popover>
                  {event.version && (
                    <code className="rounded-sm border bg-sunken px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                      {event.version}
                    </code>
                  )}
                  {event.environment && (
                    <Badge variant="outline" className="h-5 px-1.5 text-[11px] font-normal text-muted-foreground">
                      {event.environment}
                    </Badge>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-3 type-meta text-muted-foreground tabular-nums">
                  <span className={cn(relation === "before" && "font-medium text-foreground")}>{relativeLabel}</span>
                  <Timestamp iso={event.occurredAt} className="hidden text-faint sm:inline" />
                  {href && (
                    <a
                      href={href}
                      target="_blank"
                      rel="noopener noreferrer"
                      aria-label={`Open link for ${event.title}`}
                      className="inline-flex items-center text-link hover:underline"
                    >
                      <ExternalLink className="size-3.5" aria-hidden />
                    </a>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </Panel>
    </section>
  );
}
