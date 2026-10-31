import { createFileRoute, notFound } from "@tanstack/react-router";
import { runQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { artifactKind } from "#/components/app/run/common";
import { VideoPlayer } from "#/components/app/run/video-player";
import { useRunPage } from "./-shared";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId/recording")({
  loader: async ({ context, params }) => {
    const run = await context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId));
    const now = Date.now();
    const live = run.artifacts.some(
      (a) => artifactKind(a) === "video" && (!a.expiresAt || new Date(a.expiresAt).getTime() > now),
    );
    if (!live) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Run", "Recording") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: RecordingTab,
});

function RecordingTab() {
  const { org, project, runId } = Route.useParams();
  const page = useRunPage(org, project, runId);
  return (
    <>
      {page.videos.length > 1 && (
        <PanelToolbar description="Each test's video; its attempts under Tests list it too." />
      )}
      <div className="flex flex-col gap-3">
        {page.videos.map((file) => (
          <VideoPlayer
            key={file.name}
            src={page.artifactUrl(file.name)}
            name={file.name}
            bytes={file.size}
            expiresAt={file.expiresAt}
            label={`the recording of ${page.run.checkName}`}
          />
        ))}
      </div>
    </>
  );
}
