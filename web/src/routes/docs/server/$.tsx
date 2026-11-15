import { createFileRoute } from "@tanstack/react-router";
import { CommandArticle, loadCommandPage } from "#/components/app/docs/command-page";
import { PageSkeleton } from "#/components/app/skeletons";
import { SERVER_BINARY } from "#/docs/shared";

export const Route = createFileRoute("/docs/server/$")({
  loader: ({ params }) => loadCommandPage(SERVER_BINARY, params._splat),
  head: ({ loaderData }) => ({
    meta: loaderData
      ? [
          { title: `${loaderData.title} · ferricheck-server · Docs · ferricheck` },
          { name: "description", content: loaderData.summary },
        ]
      : [],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: CommandPage,
});

function CommandPage() {
  return <CommandArticle page={Route.useLoaderData()} />;
}
