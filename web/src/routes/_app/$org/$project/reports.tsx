import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { slaReportQuery } from "#/api/queries";
import { ReportsSection } from "#/components/app/sections/reports";
import { PageSkeleton } from "#/components/app/skeletons";
import { reportQuery, reportsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/reports")({
  validateSearch: reportsSearch,
  loaderDeps: ({ search }) => search,
  loader: ({ context, params, deps }) =>
    context.queryClient.prefetchQuery(slaReportQuery(params.org, reportQuery({ ...deps, project: [params.project] }))),
  staticData: { crumb: "Reports", section: "reports" },
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Reports,
});

function Reports() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ReportsSection
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
