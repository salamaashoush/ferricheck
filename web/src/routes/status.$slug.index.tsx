import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { SearchX } from "lucide-react";
import { z } from "zod";
import { publicStatusQuery } from "#/api/queries";
import { UptimeBars } from "#/components/app/charts";
import { EmptyState } from "#/components/app/empty-state";
import { Hydrated } from "#/components/app/hydrated";
import { Panel } from "#/components/app/page";
import { PastReport, PublicFrame, ReportCard, StatusBanner } from "#/components/app/public-status";
import { StatusDot, TEXT, statusLabel, toneOf } from "#/components/app/status";
import { Skeleton } from "#/components/ui/skeleton";
import { percent } from "#/lib/format";
import { Tooltips } from "#/components/app/chrome";

export const Route = createFileRoute("/status/$slug/")({
  validateSearch: z.object({ preview: z.boolean().optional() }),
  loaderDeps: ({ search }) => ({ preview: search.preview ?? false }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureQueryData(publicStatusQuery(params.slug, deps.preview)),
  head: ({ loaderData }) => ({
    meta: [
      { title: loaderData ? `${loaderData.title} status` : "Status" },
      { name: "description", content: loaderData?.description ?? "" },
    ],
  }),
  pendingComponent: () => (
    <div
      className="mx-auto flex max-w-[720px] flex-col gap-6 px-4 py-12 md:py-16"
      aria-busy="true"
      aria-label="Loading"
    >
      <Skeleton className="h-8 w-56" />
      <Skeleton className="h-12 w-full rounded-lg" />
      <Skeleton className="h-40 w-full rounded-lg" />
    </div>
  ),
  component: PublicStatus,
  notFoundComponent: () => (
    <div className="mx-auto flex min-h-svh max-w-[720px] items-center px-4">
      <Hydrated />
      <EmptyState
        icon={SearchX}
        title="This status page does not exist"
        description="Check the address, or ask the team that runs the service for the right link."
      />
    </div>
  ),
});

function PublicStatus() {
  return (
    <Tooltips>
      <PublicStatusPage />
    </Tooltips>
  );
}

function PublicStatusPage() {
  const { slug } = Route.useParams();
  const { preview = false } = Route.useSearch();
  const { data } = useSuspenseQuery(publicStatusQuery(slug, preview));
  const groups = new Map<string, typeof data.components>();
  for (const component of data.components) {
    const group = groups.get(component.groupName) ?? [];
    group.push(component);
    groups.set(component.groupName, group);
  }
  return (
    <PublicFrame
      slug={slug}
      title={data.title}
      description={data.description}
      preview={data.preview}
      generatedAt={data.generatedAt}
      subscriptions={data.subscriptions}
      look={data}
    >
      <StatusBanner status={data.status} components={data.components} />
      {data.reports.map((report) => (
        <ReportCard key={report.id} report={report} slug={slug} preview={preview} />
      ))}
      {data.maintenance.map((report) => (
        <ReportCard key={report.id} report={report} slug={slug} preview={preview} />
      ))}

      {[...groups.entries()].map(([group, components]) => (
        <section key={group || "default"} className="mt-8" aria-label={group || "Components"}>
          {group && <h2 className="mb-3 type-heading">{group}</h2>}
          <Panel className="divide-y">
            {components.map((component) => (
              <div key={component.id} className="flex flex-col gap-2 px-4 py-4">
                <div className="flex items-center gap-2.5">
                  <StatusDot status={component.status} />
                  <span className="min-w-0 flex-1 truncate font-medium">{component.name}</span>
                  {component.status !== "operational" && (
                    <span className={TEXT[toneOf(component.status)]}>{statusLabel(component.status)}</span>
                  )}
                  {component.uptime90d != null && (
                    <span className="text-muted-foreground tabular-nums">{percent(component.uptime90d)} uptime</span>
                  )}
                </div>
                {component.description && <p className="type-meta text-muted-foreground">{component.description}</p>}
                <UptimeBars
                  days={component.days.map((day) => ({
                    day: day.day,
                    uptime: day.uptime,
                    notes: day.reports.map((report) => `${report.title} (${statusLabel(report.impact).toLowerCase()})`),
                  }))}
                />
                <div className="flex justify-between type-meta text-faint">
                  <span>90 days ago</span>
                  <span>Today</span>
                </div>
              </div>
            ))}
          </Panel>
        </section>
      ))}

      <section className="mt-10" aria-label="Past incidents">
        <h2 className="mb-3 type-heading">Past incidents</h2>
        {data.recent.length === 0 ? (
          <p className="rounded-lg border bg-card px-4 py-3 text-muted-foreground">No incidents in the last 14 days.</p>
        ) : (
          <ol className="divide-y rounded-lg border bg-card">
            {data.recent.map((report) => (
              <PastReport key={report.id} report={report} slug={slug} preview={preview} />
            ))}
          </ol>
        )}
      </section>
    </PublicFrame>
  );
}
