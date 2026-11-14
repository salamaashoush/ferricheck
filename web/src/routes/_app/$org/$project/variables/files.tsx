import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { browserFilesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { FilesPanel } from "#/components/app/sections/variables";
import { projectListSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/variables/files")({
  validateSearch: projectListSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(browserFilesQuery(params.org, params.project)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Files") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: FilesTab,
});

function FilesTab() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <FilesPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
