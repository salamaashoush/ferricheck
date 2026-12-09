import { createFileRoute } from "@tanstack/react-router";
import { pages } from "virtual:docs";
import { OnboardAgentPill } from "#/components/app/connect-agent";
import { DocsArticle } from "#/components/app/docs/article";
import { DocsContent } from "#/components/app/docs/render";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/docs/")({
  loader: async () => (await pages["/docs"]!()).default,
  head: ({ loaderData }) => ({
    meta: [
      { title: "Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: Landing,
});

function Landing() {
  const page = Route.useLoaderData();
  return (
    <DocsArticle
      path="/docs"
      title={page.title}
      summary={page.summary}
      headings={page.headings}
      markdown={page.markdown}
    >
      <div className="mb-6 flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-muted/25 px-4 py-3">
        <div className="flex flex-col gap-0.5">
          <p className="text-sm font-medium">Set up with your coding agent</p>
          <p className="type-meta text-muted-foreground">
            Copy a single prompt to configure the MCP server and CLI automatically.
          </p>
        </div>
        <OnboardAgentPill />
      </div>
      <DocsContent tree={page.tree} />
    </DocsArticle>
  );
}
