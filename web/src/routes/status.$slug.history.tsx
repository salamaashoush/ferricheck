import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { z } from "zod";
import { publicHistoryQuery, publicStatusQuery } from "#/api/queries";
import { PastReport, PublicFrame } from "#/components/app/public-status";
import type { PublicReport } from "#/components/app/public-status";
import { Button } from "#/components/ui/button";
import { month } from "#/lib/format";
import { Tooltips } from "#/components/app/chrome";

export const Route = createFileRoute("/status/$slug/history")({
  validateSearch: z.object({ preview: z.boolean().optional() }),
  loaderDeps: ({ search }) => ({ preview: search.preview ?? false }),
  loader: async ({ context, params, deps }) => {
    await Promise.all([
      context.queryClient.ensureQueryData(publicStatusQuery(params.slug, deps.preview)),
      context.queryClient.ensureInfiniteQueryData(publicHistoryQuery(params.slug, deps.preview)),
    ]);
  },
  head: () => ({ meta: [{ title: "Incident history" }] }),
  component: History,
});

const monthOf = (report: PublicReport, timeZone: string) => month(report.resolvedAt ?? report.publishedAt, timeZone);

function History() {
  return (
    <Tooltips>
      <HistoryPage />
    </Tooltips>
  );
}

function HistoryPage() {
  const { slug } = Route.useParams();
  const { preview = false } = Route.useSearch();
  const { data: page } = useSuspenseQuery(publicStatusQuery(slug, preview));
  const history = useSuspenseInfiniteQuery(publicHistoryQuery(slug, preview));
  const reports = history.data.pages.flatMap((result) => result.items);
  const months = new Map<string, PublicReport[]>();
  for (const report of reports) {
    const key = monthOf(report, page.timezone);
    months.set(key, [...(months.get(key) ?? []), report]);
  }
  return (
    <PublicFrame slug={slug} title={page.title} preview={page.preview} look={page}>
      <h2 className="mt-8 type-heading">Incident history</h2>
      {reports.length === 0 && (
        <p className="mt-3 rounded-lg border bg-card px-4 py-3 text-muted-foreground">Nothing has been reported yet.</p>
      )}
      {[...months.entries()].map(([name, items]) => (
        <section key={name} className="mt-6" aria-label={name}>
          <h3 className="mb-2 type-label text-muted-foreground">{name}</h3>
          <ol className="divide-y rounded-lg border bg-card">
            {items.map((report) => (
              <PastReport key={report.id} report={report} slug={slug} preview={preview} />
            ))}
          </ol>
        </section>
      ))}
      {history.hasNextPage && (
        <Button
          variant="outline"
          className="mt-6 self-center"
          disabled={history.isFetchingNextPage}
          onClick={() => void history.fetchNextPage()}
        >
          Show older
        </Button>
      )}
    </PublicFrame>
  );
}
