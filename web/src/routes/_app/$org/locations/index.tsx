import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Lock, MapPin, Plus } from "lucide-react";
import { z } from "zod";
import { cn } from "cn";
import { locationsQuery, orgQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { DataTable, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { InlineAlert } from "#/components/app/inline-alert";
import {
  LocationCapabilitiesCell,
  LocationStatus,
  NewLocationDialog,
  grantSummary,
  plural,
} from "#/components/app/locations";
import { Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { managesLocations } from "#/lib/locations";

const STATUSES = ["online", "offline", "never_connected", "paused"] as const;
type Status = (typeof STATUSES)[number];

export const Route = createFileRoute("/_app/$org/locations/")({
  validateSearch: z.object({
    q: z.string().optional(),
    status: z.enum(STATUSES).optional(),
    create: z.boolean().optional(),
  }),
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Locations,
});

/** Past this many private locations the list gets a search and a status filter. */
const FILTER_FROM = 8;

const STATUS_LABEL: Record<Status, string> = {
  online: "Online",
  offline: "Offline",
  never_connected: "Never connected",
  paused: "Paused",
};

function columns(org: string, shared: boolean): Column<Location>[] {
  return [
    { id: "status", header: "Status", width: "w-40", cell: (l) => <LocationStatus location={l} /> },
    {
      id: "name",
      header: "Location",
      grow: true,
      cell: (l) => (
        <span className="flex min-w-0 items-center gap-2">
          <Link to="/$org/locations/$locationId" params={{ org, locationId: l.id }} className={cn("truncate", rowLink)}>
            {l.name}
          </Link>
          {l.outdatedRunners > 0 && (
            <Badge variant="outline" className="shrink-0">
              Outdated
            </Badge>
          )}
        </span>
      ),
    },
    {
      id: "id",
      header: "ID",
      hideBelow: "md",
      cell: (l) => <span className="font-mono type-meta text-muted-foreground">{l.slug}</span>,
    },
    {
      id: "region",
      header: "Region",
      hideBelow: "lg",
      cell: (l) => <span className="text-muted-foreground">{l.region}</span>,
    },
    {
      id: "capabilities",
      header: "Browsers",
      hideBelow: "md",
      cell: (l) => <LocationCapabilitiesCell location={l} />,
    },
    ...(shared
      ? [
          {
            id: "isolation",
            header: "Isolation",
            hideBelow: "sm" as const,
            cell: (l: Location) =>
              l.isolation === "sandbox" ? (
                <span className="text-muted-foreground">Sandboxed</span>
              ) : (
                <span className="text-muted-foreground">Processes</span>
              ),
          },
        ]
      : [
          {
            id: "projects",
            header: "Projects",
            hideBelow: "md" as const,
            cell: (l: Location) =>
              l.grant.allProjects ? (
                <span className="text-muted-foreground">Every project</span>
              ) : (
                <span
                  className="flex min-w-0 items-center gap-1.5"
                  title={`Limited to ${l.grant.projects.map((project) => project.name).join(", ") || "no project"}`}
                >
                  <Lock aria-label="Limited" className="size-3.5 shrink-0 text-muted-foreground" />
                  <span className="truncate">{grantSummary(l.grant, 1)}</span>
                </span>
              ),
          },
        ]),
    shared
      ? {
          id: "runners",
          header: "Runners online",
          align: "end",
          cell: (l) => <span className="tabular-nums">{l.runnersOnline}</span>,
        }
      : {
          id: "runners",
          header: "Runners online",
          align: "end",
          cell: (l) =>
            l.runnersTotal > 0 ? (
              <span className="tabular-nums">{`${l.runnersOnline} of ${l.runnersTotal}`}</span>
            ) : (
              <span className="text-faint">None yet</span>
            ),
        },
    { id: "checks", header: "Checks", align: "end", hideBelow: "sm", cell: (l) => l.checks },
    { id: "queued", header: "Queued", align: "end", hideBelow: "sm", cell: (l) => l.queued },
  ];
}

/** The one condition worth a line above the lists: locations that stopped running checks. */
function Attention({ org, locations }: { org: string; locations: Location[] }) {
  const broken = locations.filter((l) => l.attention);
  if (broken.length === 0) return null;
  if (broken.length > 1) {
    return (
      <InlineAlert tone="bad" title={`${broken.length} locations have no runner online`} className="mb-6">
        {broken.map((l) => l.name).join(", ")}. Checks there are not running.
      </InlineAlert>
    );
  }
  const [location] = broken as [Location];
  return (
    <InlineAlert
      tone="bad"
      className="mb-6"
      title={
        location.status === "never_connected"
          ? `No runner has ever connected to ${location.name}`
          : `${location.name} has no runner online`
      }
      action={
        <Button asChild variant="outline" size="sm">
          <Link to="/$org/locations/$locationId" params={{ org, locationId: location.id }}>
            View location
          </Link>
        </Button>
      }
    >
      {location.checks > 0
        ? `${plural(location.checks, "check")} there ${location.checks === 1 ? "is" : "are"} not running.`
        : "Admins were told."}
    </InlineAlert>
  );
}

function Locations() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = managesLocations(organization);
  const [creating, setCreating] = useCreateDialog();
  const shared = locations.filter((l) => !l.private);
  const own = locations.filter((l) => l.private);
  const filtering = own.length > FILTER_FROM;
  const query = (search.q ?? "").trim().toLowerCase();
  const shown = own.filter(
    (l) =>
      (!search.status || l.status === search.status) &&
      (!query ||
        l.name.toLowerCase().includes(query) ||
        l.slug.includes(query) ||
        l.region.toLowerCase().includes(query)),
  );
  const online = own.reduce((sum, l) => sum + l.runnersOnline, 0);
  const total = own.reduce((sum, l) => sum + l.runnersTotal, 0);
  const setSearch = (next: { q?: string; status?: Status }) =>
    void navigate({ search: (prev) => ({ ...prev, ...next }), replace: true });
  const newLocation = admin && (
    <Button onClick={() => setCreating(true)}>
      <Plus /> New location
    </Button>
  );
  return (
    <Page>
      <PageHeader
        title="Locations"
        description="Where checks, suites and sessions run. A private location is runners you host inside your own network; they only call out to ferricheck."
        meta={
          own.length > 0
            ? [`${plural(own.length, "private location")}, ${online} of ${plural(total, "runner")} online`]
            : undefined
        }
        actions={own.length > 0 && newLocation}
      />
      <Attention org={org} locations={locations} />

      <Section
        id="private"
        title="Private locations"
        description={
          admin
            ? "Yours. Runners you start inside your network reach what that network reaches."
            : "Yours. Runners you start inside your network reach what that network reaches. Only owners and admins add locations."
        }
      >
        {filtering && (
          <FilterBar
            active={(search.q ? 1 : 0) + (search.status ? 1 : 0)}
            onClear={() => setSearch({ q: undefined, status: undefined })}
          >
            <SearchField
              value={search.q ?? ""}
              onChange={(q) => setSearch({ q: q || undefined })}
              placeholder="Search locations"
              label="Search locations"
            />
            <SegmentedControl
              label="Status"
              value={search.status ?? "all"}
              onChange={(value) => setSearch({ status: value === "all" ? undefined : value })}
              items={[
                { value: "all" as const, label: "All", count: own.length },
                ...STATUSES.map((status) => ({
                  value: status,
                  label: STATUS_LABEL[status],
                  count: own.filter((l) => l.status === status).length,
                })),
              ]}
            />
          </FilterBar>
        )}
        <DataTable
          label="Private locations"
          rows={shown}
          rowKey={(l) => l.id}
          columns={columns(org, false)}
          empty={
            own.length > 0 ? (
              <EmptyState
                variant="inline"
                title={`No locations match${search.q ? ` “${search.q}”` : " this filter"}.`}
                action={
                  <Button variant="outline" size="sm" onClick={() => setSearch({ q: undefined, status: undefined })}>
                    Clear filters
                  </Button>
                }
              />
            ) : (
              <EmptyState
                icon={MapPin}
                title="No private locations yet"
                description={
                  <>
                    Run checks from inside your own network, against services the internet cannot reach. Only need a few
                    hosts? A project's tunnel reaches them from the shared locations.
                  </>
                }
                action={newLocation}
              />
            )
          }
        />
      </Section>

      <Section
        id="shared"
        title="Shared locations"
        description="Run by this server for every organization. Sandboxed ones run each job's code in a fresh container. Queued counts your organization's work only."
      >
        <DataTable
          label="Shared locations"
          rows={shared}
          rowKey={(l) => l.id}
          columns={columns(org, true)}
          empty={<EmptyState variant="inline" title="This server runs no shared locations." />}
        />
      </Section>

      {admin && <NewLocationDialog org={org} open={creating} onOpenChange={setCreating} />}
    </Page>
  );
}
