import { createFileRoute } from "@tanstack/react-router";
import { CommandArticle } from "#/components/app/docs/command-page";
import { PageSkeleton } from "#/components/app/skeletons";
import { loadCommandPage } from "#/docs/command-route";
import { CLI_BINARY } from "#/docs/shared";

export const Route = createFileRoute("/docs/cli/$")({
  loader: ({ params }) => loadCommandPage(CLI_BINARY, params._splat),
  head: ({ loaderData }) => ({
    meta: loaderData
      ? [
          { title: `${loaderData.title} · CLI · Docs · ferricheck` },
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
