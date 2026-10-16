import { createFileRoute } from "@tanstack/react-router";
import { useInfiniteQuery } from "@tanstack/react-query";
import { auditQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { Button } from "#/components/ui/button";
import { Card, CardContent } from "#/components/ui/card";
import { Skeleton } from "#/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/audit")({
  head: () => ({ meta: [{ title: "Audit log · ferricheck" }] }),
  component: Audit,
});

function Audit() {
  const { org } = Route.useParams();
  const audit = useInfiniteQuery(auditQuery(org));
  const entries = audit.data?.pages.flatMap((page) => page.items) ?? [];
  return (
    <Page className="max-w-5xl">
      <PageHeader title="Audit log" description="Who changed what, from where. Admins only." />
      <Card>
        <CardContent>
          {audit.isPending ? (
            <Skeleton className="h-64" />
          ) : audit.isError ? (
            <p className="py-6 text-center text-sm text-muted-foreground">Only admins can read the audit log.</p>
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>When</TableHead>
                  <TableHead>Who</TableHead>
                  <TableHead>Action</TableHead>
                  <TableHead className="hidden md:table-cell">Details</TableHead>
                  <TableHead className="hidden lg:table-cell">From</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {entries.map((entry) => (
                  <TableRow key={entry.id}>
                    <TableCell className="whitespace-nowrap text-muted-foreground">{when(entry.createdAt)}</TableCell>
                    <TableCell>{entry.actorName ?? (entry.actorKey ? `key ${entry.actorKey}` : "system")}</TableCell>
                    <TableCell className="font-mono text-xs">{entry.action}</TableCell>
                    <TableCell className="hidden max-w-xs truncate font-mono text-xs text-muted-foreground md:table-cell">
                      {JSON.stringify(entry.data)}
                    </TableCell>
                    <TableCell className="hidden text-muted-foreground lg:table-cell">{entry.ip ?? ""}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
          {audit.hasNextPage && (
            <Button variant="ghost" className="mt-2 w-full" onClick={() => void audit.fetchNextPage()}>
              Load more
            </Button>
          )}
        </CardContent>
      </Card>
    </Page>
  );
}
