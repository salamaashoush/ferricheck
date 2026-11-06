import { createFileRoute } from "@tanstack/react-router";
import { api, generated, pages } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { Intro, OperationList, RefHeading } from "#/components/app/docs/reference";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/docs/api/")({
  loader: async () => ({
    intro: (await pages["/docs/api"]!()).default,
    markdown: (await generated["/docs/api"]!()).default.markdown,
  }),
  head: ({ loaderData }) => ({
    meta: [
      { title: "API · Reference · Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.intro.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: ApiIndex,
});

function ApiIndex() {
  const { intro, markdown } = Route.useLoaderData();
  const tags = [...new Map(api.map((op) => [op.tag, op.tagTitle]))];
  return (
    <DocsArticle
      path="/docs/api"
      title={intro.title}
      summary={intro.summary}
      headings={[...intro.headings, ...tags.map(([tag, title]) => ({ id: tag, label: title, level: 2 }))]}
      markdown={markdown}
    >
      <Intro page={intro} />
      {tags.map(([tag, title]) => (
        <section key={tag}>
          <RefHeading id={tag}>{title}</RefHeading>
          <OperationList operations={api.filter((op) => op.tag === tag)} />
        </section>
      ))}
    </DocsArticle>
  );
}
