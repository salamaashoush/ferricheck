import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CircleAlert, CircleCheck, TriangleAlert } from "lucide-react";
import { publicStatusQuery } from "#/api/queries";
import { Logo } from "#/components/app/brand";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ago, percent } from "#/lib/format";

export const Route = createFileRoute("/status/$slug")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(publicStatusQuery(params.slug)),
  head: ({ loaderData }) => ({
    meta: [
      { title: loaderData ? `${loaderData.title} status` : "Status" },
      { name: "description", content: loaderData?.description ?? "" },
    ],
  }),
  component: PublicStatus,
  notFoundComponent: () => <p className="p-16 text-center text-muted-foreground">This status page does not exist.</p>,
});

const BANNER = {
  operational: {
    icon: CircleCheck,
    text: "All systems operational",
    className: "bg-success/10 text-success border-success/30",
  },
  degraded: {
    icon: TriangleAlert,
    text: "Some systems are slow",
    className: "bg-warning/10 text-warning border-warning/30",
  },
  outage: {
    icon: CircleAlert,
    text: "Some systems are down",
    className: "bg-destructive/10 text-destructive border-destructive/30",
  },
  unknown: { icon: CircleCheck, text: "No data yet", className: "bg-muted text-muted-foreground" },
} as const;

function bar(uptime: number | null | undefined): string {
  if (uptime == null) return "bg-muted";
  if (uptime >= 99.9) return "bg-success";
  if (uptime >= 99) return "bg-success/60";
  if (uptime >= 95) return "bg-warning";
  return "bg-destructive";
}

function PublicStatus() {
  const { slug } = Route.useParams();
  const { data } = useSuspenseQuery(publicStatusQuery(slug));
  const banner = BANNER[data.status as keyof typeof BANNER] ?? BANNER.unknown;
  const groups = new Map<string, typeof data.components>();
  for (const component of data.components) {
    const group = groups.get(component.groupName) ?? [];
    group.push(component);
    groups.set(component.groupName, group);
  }
  const active = data.notices.filter((n) => n.status !== "resolved");
  const past = data.notices.filter((n) => n.status === "resolved");
  return (
    <div className="min-h-svh bg-muted/30">
      <div className="mx-auto flex max-w-3xl flex-col gap-6 px-4 py-12">
        <header className="flex flex-col gap-2">
          <h1 className="text-3xl font-semibold tracking-tight">{data.title}</h1>
          {data.description && <p className="text-muted-foreground">{data.description}</p>}
        </header>
        <div className={`flex items-center gap-3 rounded-lg border p-4 font-medium ${banner.className}`}>
          <banner.icon className="size-5" />
          {banner.text}
        </div>
        {active.map((notice) => (
          <Card key={notice.id} className="border-warning/40">
            <CardHeader>
              <CardTitle className="flex items-center gap-2 text-base">
                <StatusBadge status={notice.impact} /> {notice.title}
              </CardTitle>
            </CardHeader>
            <CardContent className="text-sm">
              <p className="capitalize text-muted-foreground">
                {notice.status} · updated {ago(notice.updatedAt)}
              </p>
              {notice.body && <p className="mt-2 whitespace-pre-wrap">{notice.body}</p>}
            </CardContent>
          </Card>
        ))}
        {[...groups.entries()].map(([group, components]) => (
          <Card key={group || "default"}>
            {group && (
              <CardHeader>
                <CardTitle className="text-base">{group}</CardTitle>
              </CardHeader>
            )}
            <CardContent className="flex flex-col gap-6">
              {components.map((component) => (
                <div key={component.name} className="flex flex-col gap-2">
                  <div className="flex items-center gap-2">
                    <StatusDot status={component.status} />
                    <span className="flex-1 font-medium">{component.name}</span>
                    <span className="text-sm text-muted-foreground tabular-nums">
                      {percent(component.uptime90d)} uptime
                    </span>
                  </div>
                  <div className="flex h-8 gap-px">
                    {component.days.map((day) => (
                      <Tooltip key={day.day}>
                        <TooltipTrigger asChild>
                          <span className={`flex-1 rounded-[2px] ${bar(day.uptime)}`} />
                        </TooltipTrigger>
                        <TooltipContent>
                          {day.day}: {day.uptime == null ? "no data" : percent(day.uptime)}
                        </TooltipContent>
                      </Tooltip>
                    ))}
                  </div>
                  <div className="flex justify-between text-xs text-muted-foreground">
                    <span>90 days ago</span>
                    <span>Today</span>
                  </div>
                </div>
              ))}
            </CardContent>
          </Card>
        ))}
        {past.length > 0 && (
          <section className="flex flex-col gap-3">
            <h2 className="font-medium">Past notices</h2>
            {past.map((notice) => (
              <div key={notice.id} className="rounded-lg border bg-background p-4 text-sm">
                <div className="font-medium">{notice.title}</div>
                <div className="text-muted-foreground">Resolved {ago(notice.resolvedAt)}</div>
                {notice.body && <p className="mt-2">{notice.body}</p>}
              </div>
            ))}
          </section>
        )}
        <footer className="flex items-center justify-center gap-2 pt-6 text-xs text-muted-foreground">
          <Logo className="size-4" /> Monitored by ferricheck · updated {ago(data.generatedAt)}
        </footer>
      </div>
    </div>
  );
}
