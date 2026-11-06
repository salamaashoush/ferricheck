import { createFileRoute, notFound } from "@tanstack/react-router";
import { generated } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { ApiExample, ApiOperationView } from "#/components/app/docs/reference";
import { PageSkeleton } from "#/components/app/skeletons";
import type { ApiOperation } from "#/docs/shared";

export const Route = createFileRoute("/docs/api/$tag/$operation")({
  loader: async ({ params }) => {
    const path = `/docs/api/${params.tag}/${params.operation}`;
    const load = generated[path];
    if (!load) throw notFound();
    const page = (await load()).default;
    const operation = page.data as ApiOperation;
    return {
      ...page,
      operation,
      crumbs: [
        { id: operation.tag, label: operation.tagTitle, to: `/docs/api#${operation.tag}` },
        { id: path, label: page.title, to: path },
      ],
    };
  },
  head: ({ loaderData }) => ({
    meta: loaderData
      ? [
          { title: `${loaderData.title} · ${loaderData.operation.tagTitle} · API · Docs · ferricheck` },
          { name: "description", content: loaderData.summary },
        ]
      : [],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: OperationPage,
});

function OperationPage() {
  const page = Route.useLoaderData();
  const { operation } = page;
  return (
    <DocsArticle
      path={page.path}
      title={page.title}
      summary=""
      headings={[]}
      markdown={page.markdown}
      meta={[
        <span key="method" className="font-mono type-meta font-medium text-foreground">
          {operation.method}
        </span>,
        <code key="path" className="font-mono type-meta">
          {operation.path}
        </code>,
      ]}
      aside={<ApiExample operation={operation} />}
    >
      <ApiOperationView operation={operation} />
    </DocsArticle>
  );
}
