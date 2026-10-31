import { createFileRoute } from "@tanstack/react-router";
import { useQueries, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ExternalLink, Megaphone } from "lucide-react";
import type { Schemas } from "#/api/client";
import { incidentQuery, statusReportQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { ReportLink, UpdateReportDialog, UpdateStream } from "#/components/app/status-reports";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId/_detail/status")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Status updates") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: StatusTab,
});

function StatusTab() {
  const { org, project, incidentId } = Route.useParams();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, project, incidentId));
  const reports = useQueries({
    queries: incident.reports.map((report) => statusReportQuery(org, report.pageId, report.reportId)),
  });
  const [updating, setUpdating] = useState<Schemas["StatusReportDetail"]>();
  if (incident.reports.length === 0) {
    return (
      <EmptyState
        icon={Megaphone}
        title="Your users have not been told"
        description={
          incident.can.includes("publish")
            ? "Publish a report to a status page from the incident's menu: readers see it at once and subscribers hear it."
            : "Members of the organization publish reports to status pages."
        }
      />
    );
  }
  return (
    <>
      <PanelToolbar description="What readers of each status page were told, newest first. Comments on the timeline never reach them." />
      <div className="flex flex-col gap-8">
        {incident.reports.map((summary, index) => {
          const report = reports[index]?.data;
          const closed = summary.state === "resolved" || summary.state === "completed";
          return (
            <section key={summary.reportId} aria-label={summary.pageTitle} className="flex flex-col gap-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex min-w-0 flex-col">
                  <ReportLink
                    org={org}
                    page={summary.pageId}
                    report={summary.reportId}
                    className="truncate type-heading hover:underline"
                  >
                    {summary.pageTitle}: {summary.title}
                  </ReportLink>
                  <span className="flex flex-wrap items-center gap-x-3 type-meta text-muted-foreground">
                    {summary.draft ? (
                      <StatusBadge status="draft" label="Draft, not published" tone="warn" />
                    ) : (
                      <StatusBadge status={summary.state} />
                    )}
                    {report?.components.map((c) => `${c.name} ${statusLabel(c.impact).toLowerCase()}`).join(", ")}
                  </span>
                </div>
                <div className="flex gap-2">
                  {incident.can.includes("publish") && !closed && report && (
                    <Button size="sm" onClick={() => setUpdating(report)}>
                      Post update
                    </Button>
                  )}
                  <Button size="sm" variant="outline" asChild>
                    <ReportLink org={org} page={summary.pageId} report={summary.reportId}>
                      <ExternalLink /> Open report
                    </ReportLink>
                  </Button>
                </div>
              </div>
              {report ? <UpdateStream updates={report.updatesList} /> : <Skeleton className="h-24 w-full" />}
            </section>
          );
        })}
      </div>
      {updating && (
        <UpdateReportDialog
          key={updating.id}
          org={org}
          report={updating}
          open
          onOpenChange={(open) => !open && setUpdating(undefined)}
        />
      )}
    </>
  );
}
