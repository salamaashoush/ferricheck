import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { z } from "zod";
import { locationsQuery, orgRunsQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { RunsTable } from "#/components/app/runs-table";
import { Button } from "#/components/ui/button";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";

export const Route = createFileRoute("/_app/$org/runs/")({
  validateSearch: z.object({ status: z.enum(["all", "failures"]).default("failures") }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationsQuery(params.org)),
  head: () => ({ meta: [{ title: "Runs · ferricheck" }] }),
  component: Runs,
});

function Runs() {
  const { org } = Route.useParams();
  const { status } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const runs = useInfiniteQuery(orgRunsQuery(org, status === "failures" ? "failures" : undefined));
  return (
    <Page>
      <PageHeader
        title="Runs"
        description="Every result from every check, newest first."
        actions={
          <ToggleGroup
            type="single"
            variant="outline"
            size="sm"
            value={status}
            onValueChange={(value) =>
              value && navigate({ search: { status: value as "all" | "failures" }, replace: true })
            }
          >
            <ToggleGroupItem value="failures" className="px-3">
              Failures
            </ToggleGroupItem>
            <ToggleGroupItem value="all" className="px-3">
              All
            </ToggleGroupItem>
          </ToggleGroup>
        }
      />
      <div className="rounded-lg border p-2">
        <RunsTable
          org={org}
          showCheck
          runs={runs.data?.pages.flatMap((page) => page.items) ?? []}
          locationName={new Map(locations.map((l) => [l.id, l.name]))}
          loading={runs.isPending}
        />
        {runs.hasNextPage && (
          <Button
            variant="ghost"
            className="mt-2 w-full"
            onClick={() => void runs.fetchNextPage()}
            disabled={runs.isFetchingNextPage}
          >
            Load more
          </Button>
        )}
      </div>
    </Page>
  );
}
