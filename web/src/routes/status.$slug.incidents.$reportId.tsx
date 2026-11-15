import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { z } from "zod";
import { publicReportQuery, publicStatusQuery } from "#/api/queries";
import { PublicFrame } from "#/components/app/public-status";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Tooltips } from "#/components/app/chrome";

export const Route = createFileRoute("/status/$slug/incidents/$reportId")({
  validateSearch: z.object({ preview: z.boolean().optional() }),
  loaderDeps: ({ search }) => ({ preview: search.preview ?? false }),
  loader: async ({ context, params, deps }) => {
    const [, report] = await Promise.all([
      context.queryClient.ensureQueryData(publicStatusQuery(params.slug, deps.preview)),
      context.queryClient.ensureQueryData(publicReportQuery(params.slug, params.reportId, deps.preview)),
    ]);
    return { title: report.title };
  },
  head: ({ loaderData }) => ({ meta: [{ title: loaderData?.title ?? "Incident" }] }),
  component: Report,
});

function Report() {
  return (
    <Tooltips>
      <ReportPage />
    </Tooltips>
  );
}

function ReportPage() {
  const { slug, reportId } = Route.useParams();
  const { preview = false } = Route.useSearch();
  const { data: page } = useSuspenseQuery(publicStatusQuery(slug, preview));
  const { data: report } = useSuspenseQuery(publicReportQuery(slug, reportId, preview));
  const names = report.components.length ? report.components.map((c) => c.name) : report.affected;
  return (
    <PublicFrame slug={slug} title={page.title} preview={page.preview} look={page}>
      <article className="mt-8" aria-label={report.title}>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="type-label text-faint">{report.kind === "maintenance" ? "Maintenance" : "Incident"}</span>
          <StatusBadge status={report.state} />
        </div>
        <h2 className="mt-1 type-title">{report.title}</h2>
        {names.length > 0 && <p className="mt-1 text-muted-foreground">Affects {names.join(", ")}</p>}
        {report.postmortem && (
          <section aria-label="What we learned" className="mt-6 rounded-lg border bg-card px-4 py-3">
            <h3 className="type-heading">What we learned</h3>
            <p className="mt-1 max-w-[72ch] type-prose whitespace-pre-wrap">{report.postmortem}</p>
          </section>
        )}
        <ol aria-label="Updates" className="mt-6 flex flex-col gap-5 border-l pl-5">
          {report.updates.map((update) => (
            <li key={`${update.createdAt}-${update.state}`} className="flex flex-col gap-1">
              <p className="type-meta text-faint">
                <span className="font-medium text-foreground">{statusLabel(update.state)}</span>,{" "}
                <Timestamp iso={update.createdAt} absolute />
                {update.editedAt && ", edited"}
              </p>
              <p className="max-w-[72ch] type-prose whitespace-pre-wrap">{update.message}</p>
            </li>
          ))}
        </ol>
      </article>
    </PublicFrame>
  );
}
