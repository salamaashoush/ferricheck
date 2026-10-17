import { createFileRoute } from "@tanstack/react-router";
import { useInfiniteQuery } from "@tanstack/react-query";
import { ScrollText } from "lucide-react";
import type { Schemas } from "#/api/client";
import { auditQuery } from "#/api/queries";
import { DataTable, LoadMore } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";

export const Route = createFileRoute("/_app/$org/settings/audit")({
  staticData: { crumb: "Audit log" },
  head: () => ({ meta: [{ title: "Audit log · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Audit,
});

type Entry = Schemas["AuditEntry"];

const COLUMNS: Column<Entry>[] = [
  {
    id: "when",
    header: "When",
    cell: (e) => <Timestamp iso={e.createdAt} absolute className="text-muted-foreground" />,
  },
  {
    id: "who",
    header: "Who",
    cell: (e) => e.actorName ?? (e.actorKey ? <span className="font-mono type-meta">key {e.actorKey}</span> : "System"),
  },
  { id: "action", header: "Action", cell: (e) => <span className="font-mono type-meta">{e.action}</span> },
  {
    id: "details",
    header: "Details",
    hideBelow: "md",
    className: "max-w-0 w-full",
    cell: (e) => <span className="block truncate font-mono type-meta text-faint">{JSON.stringify(e.data)}</span>,
  },
  {
    id: "from",
    header: "From",
    hideBelow: "lg",
    cell: (e) => <span className="font-mono type-meta text-faint">{e.ip ?? ""}</span>,
  },
];

function Audit() {
  const { org } = Route.useParams();
  const audit = useInfiniteQuery(auditQuery(org));
  const entries = audit.data?.pages.flatMap((page) => page.items);
  return (
    <>
      <PageHeader title="Audit log" description="Who changed what, from where. Admins only." />
      <DataTable
        label="Audit log"
        density="compact"
        rows={entries}
        loading={audit.isPending}
        error={audit.error && { message: "Only owners and admins can read the audit log." }}
        rowKey={(e) => e.id}
        columns={COLUMNS}
        footer={
          entries && (
            <LoadMore
              shown={entries.length}
              hasMore={!!audit.hasNextPage}
              loading={audit.isFetchingNextPage}
              onLoad={() => void audit.fetchNextPage()}
            />
          )
        }
        empty={
          <EmptyState
            icon={ScrollText}
            title="Nothing recorded yet"
            description="Changes to checks, alerts, members and keys appear here."
          />
        }
      />
    </>
  );
}
