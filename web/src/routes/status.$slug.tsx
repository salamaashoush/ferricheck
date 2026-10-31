import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CircleAlert, CircleCheck, CircleDashed, SearchX, TriangleAlert } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { publicStatusQuery } from "#/api/queries";
import { Logo } from "#/components/app/brand";
import { UptimeBars } from "#/components/app/charts";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { StatusBadge, StatusDot, TEXT, statusLabel, toneOf } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { cn } from "cn";
import { Skeleton } from "#/components/ui/skeleton";
import { percent } from "#/lib/format";
import { Hydrated } from "#/components/app/hydrated";

export const Route = createFileRoute("/status/$slug")({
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
      <EmptyState
        icon={SearchX}
        title="This status page does not exist"
        description="Check the address, or ask the team that runs the service for the right link."
      />
    </div>
  ),
});

const BANNER: Record<string, { icon: LucideIcon; text: string; className: string }> = {
  operational: { icon: CircleCheck, text: "All systems operational", className: "bg-ok-subtle text-ok-foreground" },
  degraded: { icon: TriangleAlert, text: "Some systems are slow", className: "bg-warn-subtle text-warn-foreground" },
  outage: { icon: CircleAlert, text: "Some systems are down", className: "bg-bad-subtle text-bad-foreground" },
  unknown: { icon: CircleDashed, text: "No data yet", className: "bg-muted text-muted-foreground" },
};

/** "Webhooks is down", "Search and Cart are slow", "4 systems are down": the banner names what is wrong. */
function headline(status: string, components: { name: string; status: string }[]): string | undefined {
  const verb = status === "outage" ? "down" : status === "degraded" ? "slow" : undefined;
  if (!verb) return undefined;
  const names = components.filter((component) => component.status === status).map((component) => component.name);
  if (names.length === 0) return undefined;
  if (names.length === 1) return `${names[0]} is ${verb}`;
  if (names.length === 2) return `${names[0]} and ${names[1]} are ${verb}`;
  return `${names.length} systems are ${verb}`;
}

function PublicStatus() {
  const { slug } = Route.useParams();
  const { preview = false } = Route.useSearch();
  const { data } = useSuspenseQuery(publicStatusQuery(slug, preview));
  const banner = BANNER[data.status] ?? BANNER.unknown!;
  const groups = new Map<string, typeof data.components>();
  for (const component of data.components) {
    const group = groups.get(component.groupName) ?? [];
    group.push(component);
    groups.set(component.groupName, group);
  }
  const active = data.notices.filter((n) => n.status !== "resolved");
  const past = data.notices.filter((n) => n.status === "resolved");
  return (
    <div className="min-h-svh bg-background">
      <div className="mx-auto flex max-w-[720px] flex-col px-4 py-12 md:py-16">
        <header>
          {data.preview && (
            <p role="note" className="mb-6 rounded-lg bg-info-subtle px-4 py-3 text-info-foreground">
              A preview for your organization. This page is not published, so nobody else can see it.
            </p>
          )}
          <h1 className="type-stat">{data.title}</h1>
          {data.description && <p className="mt-1 type-prose text-muted-foreground">{data.description}</p>}
          <Hydrated />
        </header>

        <div
          role="status"
          className={cn("mt-6 flex items-center gap-3 rounded-lg px-4 py-3 font-medium", banner.className)}
        >
          <banner.icon className="size-5 shrink-0" aria-hidden />
          {headline(data.status, data.components) ?? banner.text}
        </div>

        {active.map((notice) => (
          <article key={notice.id} className="mt-4 rounded-lg border border-l-[3px] border-l-warn bg-card px-4 py-3">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <h2 className="type-heading">{notice.title}</h2>
              <StatusBadge status={notice.status} />
            </div>
            <p className="mt-0.5 type-meta text-faint">
              {statusLabel(notice.impact)} impact, updated <Timestamp iso={notice.updatedAt} />
            </p>
            {notice.body && <p className="mt-2 type-prose whitespace-pre-wrap">{notice.body}</p>}
          </article>
        ))}

        {[...groups.entries()].map(([group, components]) => (
          <section key={group || "default"} className="mt-8">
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
                    <span className="text-muted-foreground tabular-nums">{percent(component.uptime90d)} uptime</span>
                  </div>
                  <UptimeBars days={component.days} />
                  <div className="flex justify-between type-meta text-faint">
                    <span>90 days ago</span>
                    <span>Today</span>
                  </div>
                </div>
              ))}
            </Panel>
          </section>
        ))}

        {past.length > 0 && (
          <section className="mt-10">
            <h2 className="mb-3 type-heading">Past notices</h2>
            <ol className="divide-y rounded-lg border bg-card">
              {past.map((notice) => (
                <li key={notice.id} className="px-4 py-3">
                  <div className="font-medium">{notice.title}</div>
                  <div className="type-meta text-faint">
                    Resolved {notice.resolvedAt ? <Timestamp iso={notice.resolvedAt} absolute /> : ""}
                  </div>
                  {notice.body && <p className="mt-1 type-prose text-muted-foreground">{notice.body}</p>}
                </li>
              ))}
            </ol>
          </section>
        )}

        <footer className="mt-12 flex items-center justify-center gap-2 type-meta text-faint">
          <Logo className="size-4" />
          <span>
            Monitored by ferricheck, updated <Timestamp iso={data.generatedAt} />
          </span>
        </footer>
      </div>
    </div>
  );
}
