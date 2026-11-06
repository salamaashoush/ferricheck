import { createFileRoute } from "@tanstack/react-router";
import { generated, pages } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { Intro, RefHeading } from "#/components/app/docs/reference";
import { SchemaFields } from "#/components/app/docs/schema";
import { PageSkeleton } from "#/components/app/skeletons";
import type { Schema } from "#/docs/shared";

export const Route = createFileRoute("/docs/reference/ferricheck-toml")({
  loader: async () => {
    const page = (await generated["/docs/reference/ferricheck-toml"]!()).default;
    return {
      intro: (await pages["/docs/reference/ferricheck-toml"]!()).default,
      markdown: page.markdown,
      schema: page.data as Schema,
    };
  },
  head: ({ loaderData }) => ({
    meta: [
      { title: "ferricheck.toml · Reference · Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.intro.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: TomlPage,
});

function TomlPage() {
  const { intro, markdown, schema } = Route.useLoaderData();
  return (
    <DocsArticle
      path="/docs/reference/ferricheck-toml"
      title={intro.title}
      summary={intro.summary}
      headings={[...intro.headings, { id: "keys", label: "Keys", level: 2 }]}
      markdown={markdown}
    >
      <Intro page={intro} />
      <RefHeading id="keys">Keys</RefHeading>
      <div className="rounded-lg border px-4">
        <SchemaFields
          schema={schema}
          defs={(schema.$defs ?? {}) as Record<string, Schema>}
          anchor={(name) => `key-${name}`}
        />
      </div>
    </DocsArticle>
  );
}
