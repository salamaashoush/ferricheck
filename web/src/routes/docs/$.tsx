import { createFileRoute, notFound } from "@tanstack/react-router";
import { pages } from "virtual:docs";
import { DocsPageView } from "#/components/app/docs/article";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/docs/$")({
  loader: async ({ params }) => {
    const load = pages[`/docs/${params._splat ?? ""}`.replace(/\/$/, "")];
    if (!load) throw notFound();
    return (await load()).default;
  },
  head: ({ loaderData }) => ({
    meta: loaderData
      ? [
          { title: `${loaderData.title} · ${loaderData.group} · Docs · ferricheck` },
          { name: "description", content: loaderData.summary },
        ]
      : [],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: WrittenPage,
});

function WrittenPage() {
  const page = Route.useLoaderData();
  return <DocsPageView page={page} />;
}
