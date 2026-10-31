import { Link } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { RotateCw, Send } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, deliveriesQuery, deliveryQuery, keys } from "#/api/queries";
import type { DeliveryFilters } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, LoadMore, Truncate, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { DetailSheet, SheetField, SheetFields } from "#/components/app/detail-sheet";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { DateRangeFilter, FacetFilter, FilterBar, parseDay } from "#/components/app/filter-bar";
import { ProjectFilter, facetOf, projectColumn, projectFacet, useProjectNames } from "#/components/app/scope";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { exact } from "#/lib/format";
import { Button } from "#/components/ui/button";

type Delivery = Schemas["Delivery"];

const STATUS = ["all", "failed", "retrying", "delivered"] as const;
const KINDS = [
  { value: "incident", label: "Incidents" },
  { value: "infrastructure", label: "Locations and tunnels" },
  { value: "suite", label: "Suites" },
  { value: "event", label: "Webhook events" },
  { value: "test", label: "Tests" },
] as const;
type Kind = (typeof KINDS)[number]["value"];
/** What the log shows until someone asks for more: what was sent to people. */
const ALERTS: Kind[] = ["incident", "infrastructure", "suite"];

export const deliveriesSearch = z.object({
  status: z.enum(STATUS).optional().catch(undefined),
  kind: z
    .array(z.enum(["incident", "infrastructure", "suite", "event", "test"]))
    .optional()
    .catch(undefined),
  channel: z.string().optional(),
  project: projectFacet,
  from: z.string().optional(),
  to: z.string().optional(),
  delivery: z.string().optional(),
});
export type DeliveriesSearch = z.infer<typeof deliveriesSearch>;

/** The API's filters for a search, with `channel` fixed on a channel's own page. */
export function deliveryFilters(search: DeliveriesSearch, project: string | null, channel?: string): DeliveryFilters {
  const from = parseDay(search.from);
  const to = parseDay(search.to);
  if (to) to.setDate(to.getDate() + 1);
  return {
    status: !search.status || search.status === "all" ? undefined : [search.status],
    kind: search.kind ?? (channel ? undefined : ALERTS),
    channel: channel ?? search.channel,
    project: facetOf(project, search.project),
    since: from?.toISOString(),
    until: to?.toISOString(),
  };
}

/** A delivery's status as the log says it; queued is its own word here. */
export function DeliveryStatus({ status }: { status: string }) {
  return <StatusBadge status={status} label={status === "queued" ? "Queued" : undefined} />;
}

/** What a delivery was about, in a few words. */
function about(delivery: Delivery): string {
  if (delivery.kind === "test") return "Test alert";
  if (delivery.incidentTitle) return `${statusLabel(delivery.event)}: ${delivery.incidentTitle}`;
  return delivery.event;
}

/**
 * The delivery log: what was sent where and what the far end answered,
 * newest first. At organization level every reached project's and the
 * alerts about none; inside a project its own; on a channel's page that
 * channel's. A row opens the attempts and the request in a sheet.
 */
export function DeliveriesPanel({
  org,
  project,
  channel,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  /** A channel's own page: no Channel filter, every kind by default. */
  channel?: string;
  search: DeliveriesSearch;
  onSearch: (patch: Partial<DeliveriesSearch>) => void;
}) {
  const filters = deliveryFilters(search, project, channel);
  const deliveries = useInfiniteQuery(deliveriesQuery(org, project, filters));
  const channels = useQuery({ ...channelsQuery(org), enabled: !channel });
  const names = useProjectNames(org);
  const rows = deliveries.data?.pages.flatMap((page) => page.items);
  const index = rows?.findIndex((row) => row.id === search.delivery) ?? -1;
  const active =
    (search.status && search.status !== "all" ? 1 : 0) +
    (search.kind ? 1 : 0) +
    (search.channel ? 1 : 0) +
    (search.project?.length ? 1 : 0) +
    (search.from || search.to ? 1 : 0);
  const clear = () =>
    onSearch({
      status: undefined,
      kind: undefined,
      channel: undefined,
      project: undefined,
      from: undefined,
      to: undefined,
    });
  const columns: Column<Delivery>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (d) => <DeliveryStatus status={d.status} />,
    },
    ...(channel
      ? []
      : [
          {
            id: "to",
            header: "To",
            width: "w-48 max-w-48",
            cell: (d: Delivery) => (
              <button
                type="button"
                className={`block max-w-full ${rowLink}`}
                onClick={() => onSearch({ delivery: d.id })}
              >
                <Truncate className="font-medium">{d.destination}</Truncate>
              </button>
            ),
          },
        ]),
    {
      id: "what",
      header: "What",
      grow: true,
      cell: (d) =>
        channel ? (
          <button type="button" className={`block max-w-full ${rowLink}`} onClick={() => onSearch({ delivery: d.id })}>
            <Truncate>{about(d)}</Truncate>
          </button>
        ) : (
          <Truncate className="text-muted-foreground">{about(d)}</Truncate>
        ),
    },
    ...(project ? [] : [projectColumn<Delivery>(org, names, (d) => d.projectSlug, { hideBelow: "lg" })]),
    {
      id: "answer",
      header: "Answer",
      width: "w-56 max-w-56",
      hideBelow: "md",
      cell: (d) => {
        const detail = d.lastError ?? d.responseExcerpt;
        return (
          <span className="flex min-w-0 items-center gap-2">
            {d.responseStatus != null && <span className="font-mono type-meta tabular-nums">{d.responseStatus}</span>}
            {detail && <Truncate className={d.lastError ? "text-bad-foreground" : "text-faint"}>{detail}</Truncate>}
          </span>
        );
      },
    },
    {
      id: "attempts",
      header: "Attempts",
      align: "end",
      width: "w-24",
      hideBelow: "sm",
      cell: (d) => <span className="text-muted-foreground tabular-nums">{d.attempts}</span>,
    },
    {
      id: "when",
      header: "When",
      align: "end",
      width: "w-32",
      cell: (d) => <Timestamp iso={d.createdAt} className="text-muted-foreground" />,
    },
  ];
  return (
    <>
      <PanelToolbar
        description={
          channel
            ? "Everything sent here, newest first. Failed deliveries retry with backoff for about two hours."
            : "What was sent where, and what the far end answered. Failed deliveries retry with backoff for about two hours."
        }
      />
      <FilterBar active={active} onClear={clear}>
        <SegmentedControl
          label="Status"
          value={search.status ?? "all"}
          onChange={(status) => onSearch({ status: status === "all" ? undefined : status })}
          items={[
            { value: "all", label: "All" },
            { value: "failed", label: "Failed", tone: "bad" },
            { value: "retrying", label: "Retrying", tone: "warn" },
            { value: "delivered", label: "Delivered", tone: "ok" },
          ]}
        />
        <FacetFilter
          title="Kind"
          options={KINDS.map((k) => ({ value: k.value, label: k.label }))}
          value={search.kind ?? (channel ? [] : ALERTS)}
          onChange={(kind) => onSearch({ kind: kind.length > 0 ? kind : undefined })}
        />
        {!channel && (channels.data?.length ?? 0) > 1 && (
          <FacetFilter
            title="Channel"
            multiple={false}
            options={(channels.data ?? []).map((c) => ({ value: c.id, label: c.name }))}
            value={search.channel ? [search.channel] : []}
            onChange={([next]) => onSearch({ channel: next })}
          />
        )}
        {!project && !channel && (
          <ProjectFilter org={org} value={search.project ?? []} onChange={(next) => onSearch({ project: next })} />
        )}
        <DateRangeFilter value={{ from: search.from, to: search.to }} onChange={(range) => onSearch(range)} />
      </FilterBar>
      <DataTable
        label="Deliveries"
        density="compact"
        rows={rows}
        loading={deliveries.isPending}
        error={deliveries.error}
        onRetry={() => void deliveries.refetch()}
        rowKey={(d) => d.id}
        activeKey={search.delivery}
        columns={columns}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!deliveries.hasNextPage}
              loading={deliveries.isFetchingNextPage}
              onLoad={() => void deliveries.fetchNextPage()}
            />
          )
        }
        empty={
          active > 0 ? (
            <EmptyState
              icon={Send}
              title="No deliveries match these filters"
              description="Widen the dates or clear a filter."
              action={
                <Button variant="outline" size="sm" onClick={clear}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={Send}
              title="Nothing delivered yet"
              description={
                channel
                  ? "Every message sent here shows with what the channel answered. Send a test to see the first."
                  : "Every alert sent to a channel shows here with what it answered."
              }
              action={
                !channel &&
                !project && (
                  <Button asChild variant="outline" size="sm">
                    <Link to="/$org/alerts/channels" params={{ org }}>
                      Open channels
                    </Link>
                  </Button>
                )
              }
            />
          )
        }
      />
      {search.delivery && (
        <DeliverySheet
          org={org}
          id={search.delivery}
          onClose={() => onSearch({ delivery: undefined })}
          onPrevious={rows && index > 0 ? () => onSearch({ delivery: rows[index - 1]!.id }) : undefined}
          onNext={
            rows && index >= 0 && index < rows.length - 1
              ? () => onSearch({ delivery: rows[index + 1]!.id })
              : undefined
          }
        />
      )}
    </>
  );
}

/** One delivery: where it went, each attempt and what was sent. */
function DeliverySheet({
  org,
  id,
  onClose,
  onPrevious,
  onNext,
}: {
  org: string;
  id: string;
  onClose: () => void;
  onPrevious?: () => void;
  onNext?: () => void;
}) {
  const can = useRights(org);
  const delivery = useQuery(deliveryQuery(org, id));
  const replay = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/deliveries/{id}/replay", { params: { path: { org, id } } })),
    { success: "Queued again", invalidates: [[...keys.org(org), "deliveries"]] },
  );
  const d = delivery.data;
  const replays =
    d &&
    can.org("channels.edit") &&
    d.channelId &&
    d.kind !== "test" &&
    d.status !== "queued" &&
    d.status !== "retrying";
  return (
    <DetailSheet
      open
      onOpenChange={(next) => !next && onClose()}
      title={d ? `${d.destination}: ${about(d)}` : "Delivery"}
      description={d && <time dateTime={d.createdAt}>{exact(d.createdAt)}</time>}
      onPrevious={onPrevious}
      onNext={onNext}
      footer={
        replays && (
          <Button variant="outline" size="sm" disabled={replay.isPending} onClick={() => replay.mutate(undefined)}>
            <RotateCw /> Send again
          </Button>
        )
      }
    >
      {d && (
        <div className="flex flex-col gap-6">
          <SheetFields>
            <SheetField label="Status">
              <DeliveryStatus status={d.status} />
            </SheetField>
            <SheetField label="To">
              {d.channelId ? (
                <Link
                  to="/$org/alerts/channels/$channelId"
                  params={{ org, channelId: d.channelId }}
                  className="text-link hover:underline"
                >
                  {d.destination}
                </Link>
              ) : (
                d.destination
              )}
            </SheetField>
            <SheetField label="Event">
              {d.kind === "event" ? <code className="font-mono type-meta">{d.event}</code> : statusLabel(d.event)}
            </SheetField>
            {d.incidentId && d.projectSlug && (
              <SheetField label="Incident">
                <Link
                  to="/$org/$project/incidents/$incidentId"
                  params={{ org, project: d.projectSlug, incidentId: d.incidentId }}
                  className="text-link hover:underline"
                >
                  {d.incidentTitle}
                </Link>
              </SheetField>
            )}
            {d.replayOf && <SheetField label="Replays">An earlier delivery, under the same webhook-id</SheetField>}
          </SheetFields>
          <div className="flex flex-col gap-2">
            <h3 className="type-subheading">Attempts</h3>
            {d.attemptsMade.length === 0 ? (
              <p className="type-meta text-muted-foreground">Not attempted yet.</p>
            ) : (
              <ol className="flex flex-col divide-y rounded-lg border">
                {d.attemptsMade.map((attempt) => (
                  <li key={attempt.number} className="flex flex-col gap-1 px-4 py-3">
                    <span className="flex items-center gap-3 type-meta">
                      <span className="font-medium">Attempt {attempt.number}</span>
                      {attempt.responseStatus != null && (
                        <span className="font-mono tabular-nums">{attempt.responseStatus}</span>
                      )}
                      {attempt.latencyMs != null && (
                        <span className="text-muted-foreground tabular-nums">{attempt.latencyMs} ms</span>
                      )}
                      <Timestamp iso={attempt.attemptedAt} className="ml-auto text-faint" />
                    </span>
                    {(attempt.error ?? attempt.responseExcerpt) && (
                      <span
                        className={`type-meta break-words ${attempt.error ? "text-bad-foreground" : "text-muted-foreground"}`}
                      >
                        {attempt.error ?? attempt.responseExcerpt}
                      </span>
                    )}
                  </li>
                ))}
              </ol>
            )}
          </div>
          {d.request != null && (
            <div className="flex flex-col gap-2">
              <h3 className="type-subheading">What was sent</h3>
              <CodeBlock code={JSON.stringify(d.request, null, 2)} language="json" />
            </div>
          )}
        </div>
      )}
    </DetailSheet>
  );
}
