import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery } from "@tanstack/react-query";
import { z } from "zod";
import { incidentsQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { KindIcon, StatusBadge } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { Skeleton } from "#/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { ago, duration } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/incidents/")({
  validateSearch: z.object({ status: z.enum(["open", "resolved", "all"]).default("open") }),
  head: () => ({ meta: [{ title: "Incidents · ferricheck" }] }),
  component: Incidents,
});

function Incidents() {
  const { org } = Route.useParams();
  const { status } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const incidents = useInfiniteQuery(incidentsQuery(org, status === "all" ? undefined : status));
  const items = incidents.data?.pages.flatMap((page) => page.items) ?? [];
  return (
    <Page>
      <PageHeader
        title="Incidents"
        description="Opened when a check crosses its failure threshold, resolved when it recovers."
      >
        <Tabs
          value={status}
          onValueChange={(value) => navigate({ search: { status: value as "open" }, replace: true })}
        >
          <TabsList>
            <TabsTrigger value="open">Open</TabsTrigger>
            <TabsTrigger value="resolved">Resolved</TabsTrigger>
            <TabsTrigger value="all">All</TabsTrigger>
          </TabsList>
        </Tabs>
      </PageHeader>
      {incidents.isPending ? (
        <Skeleton className="h-64" />
      ) : items.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyTitle>{status === "open" ? "All clear" : "No incidents"}</EmptyTitle>
            <EmptyDescription>
              {status === "open" ? "Nothing is failing right now." : "Nothing has failed yet."}
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <div className="rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Status</TableHead>
                <TableHead>Incident</TableHead>
                <TableHead className="hidden md:table-cell">Opened</TableHead>
                <TableHead className="hidden md:table-cell">Duration</TableHead>
                <TableHead className="hidden lg:table-cell">Acknowledged by</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {items.map((incident) => (
                <TableRow
                  key={incident.id}
                  className="cursor-pointer"
                  onClick={() =>
                    navigate({
                      to: "/$org/incidents/$incidentId",
                      params: { org, incidentId: incident.id },
                    })
                  }
                >
                  <TableCell>
                    <StatusBadge status={incident.status} />
                  </TableCell>
                  <TableCell>
                    <div className="flex items-center gap-2 font-medium">
                      <KindIcon kind={incident.checkKind as CheckKind} />
                      <Link
                        to="/$org/incidents/$incidentId"
                        params={{ org, incidentId: incident.id }}
                        className="hover:underline"
                        onClick={(event) => event.stopPropagation()}
                      >
                        {incident.checkName}
                      </Link>
                    </div>
                    <div className="max-w-xl truncate text-xs text-muted-foreground">
                      {incident.cause ?? incident.title}
                    </div>
                  </TableCell>
                  <TableCell className="hidden text-muted-foreground md:table-cell">{ago(incident.openedAt)}</TableCell>
                  <TableCell className="hidden tabular-nums md:table-cell">
                    {duration(incident.openedAt, incident.resolvedAt)}
                  </TableCell>
                  <TableCell className="hidden text-muted-foreground lg:table-cell">
                    {incident.acknowledgedBy ?? "—"}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      {incidents.hasNextPage && (
        <Button variant="ghost" className="mt-2 w-full" onClick={() => void incidents.fetchNextPage()}>
          Load more
        </Button>
      )}
    </Page>
  );
}
