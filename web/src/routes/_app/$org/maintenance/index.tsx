import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { CalendarClock, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, keys, maintenanceQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import {
  MaintenanceForm,
  WindowStatus,
  describeScope,
  describeWhen,
  newWindow,
} from "#/components/app/maintenance-form";
import { Narrow, Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { duration } from "#/lib/format";
import { localTimeZone } from "#/lib/time-zone";

export const Route = createFileRoute("/_app/$org/maintenance/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(maintenanceQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Maintenance · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Maintenance,
});

function Maintenance() {
  const { org } = Route.useParams();
  const { data: windows } = useSuspenseQuery(maintenanceQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  // The server renders without the visitor's time zone; the form starts in it once the browser can say.
  const [zone, setZone] = useState<string>();
  useEffect(() => setZone(localTimeZone()), []);
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id } } })),
    {
      success: "Window removed",
      invalidates: [[...keys.org(org), "maintenance"]],
    },
  );
  const checkName = new Map(checks.map((c) => [c.id, c.name]));
  const columns: Column<Schemas["Window"]>[] = [
    {
      id: "name",
      header: "Window",
      grow: true,
      cell: (window) => (
        <div className="flex min-w-0 flex-col">
          <Link
            to="/$org/maintenance/$windowId"
            params={{ org, windowId: window.id }}
            className={`truncate font-medium ${rowLink}`}
          >
            {window.name}
          </Link>
          <span className="truncate type-meta text-faint">
            {describeScope(window, (id) => checkName.get(id) ?? "Deleted check")}
          </span>
        </div>
      ),
    },
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (window) => <WindowStatus window={window} />,
    },
    {
      id: "when",
      header: "When",
      hideBelow: "md",
      cell: (window) => <span className="text-muted-foreground tabular-nums">{describeWhen(window)}</span>,
    },
    {
      id: "length",
      header: "Length",
      align: "end",
      hideBelow: "sm",
      cell: (window) => duration(window.startsAt, window.endsAt),
    },
    {
      id: "remove",
      header: <span className="sr-only">Remove</span>,
      width: "w-10",
      cell: (window) => (
        <Confirm
          title={`Remove ${window.name}?`}
          description="Alerts resume for these checks at once if the window is active."
          action="Remove window"
          onConfirm={() => remove.mutate(window.id)}
        >
          <Button variant="ghost" size="icon-sm" aria-label={`Remove ${window.name}`} className={aboveRowLink}>
            <Trash2 />
          </Button>
        </Confirm>
      ),
    },
  ];
  return (
    <Page>
      <PageHeader
        title="Maintenance"
        description="During a window checks keep running and recording, but nobody is alerted and the runs are marked."
      />
      <Narrow>
        {zone ? (
          <MaintenanceForm
            org={org}
            initial={newWindow(zone)}
            onSaved={(window) => toast.success(`Scheduled ${window.name}`)}
          />
        ) : (
          <Skeleton className="h-96" />
        )}
      </Narrow>
      <Section id="windows" title="Windows">
        <DataTable
          label="Maintenance windows"
          rows={windows}
          rowKey={(window) => window.id}
          columns={columns}
          empty={
            <EmptyState
              icon={CalendarClock}
              title="No windows scheduled"
              description="Schedule one above before planned work, so a deploy does not page anyone."
            />
          }
        />
      </Section>
    </Page>
  );
}
