import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { orgBrowserFilesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { FilesPanel } from "#/components/app/sections/variables";
import { projectListSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/variables/_tabs/files")({
  validateSearch: projectListSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureInfiniteQueryData(orgBrowserFilesQuery(params.org, deps.project)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Files") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: FilesTab,
});

function FilesTab() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <FilesPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
