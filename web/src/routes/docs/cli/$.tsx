import { createFileRoute, notFound } from "@tanstack/react-router";
import { generated } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { CliCommandView, CliExamples } from "#/components/app/docs/reference";
import { PageSkeleton } from "#/components/app/skeletons";
import type { CliPage } from "#/docs/shared";

export const Route = createFileRoute("/docs/cli/$")({
  loader: async ({ params }) => {
    const path = `/docs/cli/${params._splat ?? ""}`.replace(/\/$/, "");
    const load = generated[path];
    if (!load) throw notFound();
    const page = (await load()).default;
    const command = page.data as CliPage;
    const crumbs = command.parent
      ? [
          {
            id: "parent",
            label: `ferricheck ${command.parent.path.join(" ")}`,
            to: `/docs/cli/${command.parent.path.join("/")}`,
          },
          { id: path, label: page.title, to: path },
        ]
      : [{ id: path, label: page.title, to: path }];
    return { ...page, command, crumbs };
  },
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
  const page = Route.useLoaderData();
  return (
    <DocsArticle
      path={page.path}
      title={page.title}
      summary={page.summary}
      headings={[]}
      markdown={page.markdown}
      aside={page.command.examples.length ? <CliExamples command={page.command} /> : undefined}
    >
      <CliCommandView command={page.command} />
    </DocsArticle>
  );
}
