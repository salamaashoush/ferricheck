import { createFileRoute } from "@tanstack/react-router";
import { generated, pages } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { Intro, McpTools, toolGroupId } from "#/components/app/docs/reference";
import { PageSkeleton } from "#/components/app/skeletons";
import type { McpTool } from "#/docs/shared";

export const Route = createFileRoute("/docs/mcp")({
  loader: async () => {
    const page = (await generated["/docs/mcp"]!()).default;
    return { intro: (await pages["/docs/mcp"]!()).default, markdown: page.markdown, tools: page.data as McpTool[] };
  },
  head: ({ loaderData }) => ({
    meta: [
      { title: "MCP tools · Reference · Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.intro.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: McpPage,
});

function McpPage() {
  const { intro, markdown, tools } = Route.useLoaderData();
  const groups = [...new Set(tools.map((tool) => tool.tagTitle))];
  return (
    <DocsArticle
      path="/docs/mcp"
      title={intro.title}
      summary={intro.summary}
      headings={[...intro.headings, ...groups.map((group) => ({ id: toolGroupId(group), label: group, level: 2 }))]}
      markdown={markdown}
    >
      <Intro page={intro} />
      <McpTools tools={tools} />
    </DocsArticle>
  );
}
